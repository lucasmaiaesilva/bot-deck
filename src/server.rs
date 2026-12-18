use crate::{
    config::{self, Result},
    model::{
        Agent, Daily, MAX_AGENT_ID, MAX_AGENTS, MAX_LABEL, MAX_SHARED_TEXT, Provider,
        RETENTION_DAYS, Rate, RateProvider, Snapshot, Status, recount_cutoff,
    },
};
use chrono::{Datelike, Days, Utc};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const MAX_MACHINES: usize = 32;
const MAX_BODY: usize = 1024 * 1024;
type Ledger = BTreeMap<String, Daily>;

#[derive(Default)]
struct State {
    machines: BTreeMap<String, Machine>,
    ledger: Ledger,
    persist_pending: bool,
}

#[derive(Default)]
struct Machine {
    discovery: Option<(Instant, Vec<Agent>)>,
    rates: Vec<Rate>,
    received: Option<Instant>,
}

#[derive(Serialize)]
struct Card<'a> {
    id: &'a str,
    name: &'a str,
    origin: Provider,
    status: Status,
    machine: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<u64>,
}

#[derive(Serialize)]
struct Detail<'a> {
    #[serde(flatten)]
    agent: Agent,
    machine: &'a str,
}

#[derive(Serialize)]
struct Widget {
    label: &'static str,
    today: Option<u64>,
    month: Option<u64>,
    week: Vec<Option<u64>>,
    daily_budget: Option<u64>,
    monthly_budget: Option<u64>,
}

#[derive(Serialize)]
struct View<'a> {
    demo: bool,
    agents: Vec<Card<'a>>,
    widgets: Vec<Widget>,
    rates: Vec<&'a Rate>,
}

#[derive(Clone, Copy)]
struct Expiry {
    stale: Duration,
    drop: Duration,
}

impl State {
    fn ingest(&mut self, snapshot: Snapshot, now: Instant, file: &Path) -> bool {
        let today = Utc::now().date_naive();
        let mut ledger = self.ledger.clone();
        prune_ledger(&mut ledger, today);
        if !ledger.contains_key(&snapshot.machine)
            && !self.machines.contains_key(&snapshot.machine)
            && ledger.len()
                + self
                    .machines
                    .keys()
                    .filter(|alias| !ledger.contains_key(*alias))
                    .count()
                >= MAX_MACHINES
        {
            return false;
        }
        let cutoff = today
            .checked_sub_days(Days::new(RETENTION_DAYS))
            .unwrap_or(today);
        let recount_start = snapshot
            .recount_days
            .and_then(|days| recount_cutoff(today, days));
        for (provider, days) in snapshot.daily {
            if provider == Provider::Openbot {
                continue;
            }
            for (day, tokens) in days.range(cutoff..=today) {
                let entry = ledger
                    .entry(snapshot.machine.clone())
                    .or_default()
                    .entry(provider)
                    .or_default()
                    .entry(*day)
                    .or_default();
                *entry = if *tokens > 0
                    && snapshot.full_recount.contains(&provider)
                    && recount_start.is_some_and(|start| *day >= start)
                {
                    *tokens
                } else {
                    (*entry).max(*tokens)
                };
            }
        }
        let ledger_changed = ledger != self.ledger;
        self.ledger = ledger;
        let machine = self.machines.entry(snapshot.machine).or_default();
        if let Some(agents) = snapshot.agents {
            machine.discovery = Some((now, agents));
        }
        machine.rates = snapshot.rates;
        machine.received = Some(now);

        if ledger_changed || self.persist_pending {
            let failed = persist(file, &self.ledger).is_err();
            if failed && !self.persist_pending {
                eprintln!("bot-deck: could not persist token totals");
            }
            self.persist_pending = failed;
        }
        true
    }

    fn detail(&self, machine: &str, id: &str, now: Instant, expiry: Expiry) -> Option<Detail<'_>> {
        let (machine, entry) = self.machines.get_key_value(machine)?;
        let (received, agents) = entry.discovery.as_ref()?;
        let age = now.duration_since(*received);
        if age >= expiry.drop {
            return None;
        }
        let mut agent = agents.iter().find(|agent| agent.id == id)?.clone();
        if age >= expiry.stale {
            agent.status = Status::Stale;
        }
        Some(Detail { agent, machine })
    }

    fn expire(&mut self, now: Instant, expiry: Expiry) {
        self.machines.retain(|_, machine| {
            if machine
                .discovery
                .as_ref()
                .is_some_and(|(received, _)| now.duration_since(*received) >= expiry.drop)
            {
                machine.discovery = None;
            }
            machine
                .received
                .is_some_and(|received| now.duration_since(received) < expiry.drop)
        });
    }

    fn view(
        &self,
        now: Instant,
        expiry: Expiry,
        budgets: &[[Option<u64>; 2]; 3],
        demo: bool,
    ) -> View<'_> {
        let mut agents = Vec::new();
        let mut rates: BTreeMap<(RateProvider, u32), &Rate> = BTreeMap::new();
        let unix = Utc::now().timestamp();
        for (label, machine) in &self.machines {
            if let Some((received, panes)) = &machine.discovery {
                let age = now.duration_since(*received);
                if age < expiry.drop {
                    agents.extend(panes.iter().map(|agent| Card {
                        id: &agent.id,
                        name: &agent.name,
                        origin: agent.origin,
                        status: if age >= expiry.stale {
                            Status::Stale
                        } else {
                            agent.status
                        },
                        machine: label,
                        context: agent.context,
                        window: agent.window,
                    }));
                }
            }
            if machine
                .received
                .is_some_and(|received| now.duration_since(received) < expiry.stale)
            {
                for rate in &machine.rates {
                    if rate.is_valid_at(unix) {
                        let entry = rates
                            .entry((rate.provider, rate.window_minutes))
                            .or_insert(rate);
                        if rate.used_percent > entry.used_percent
                            || (rate.used_percent == entry.used_percent
                                && rate.resets_at > entry.resets_at)
                        {
                            *entry = rate;
                        }
                    }
                }
            }
        }
        agents.sort_unstable_by_key(|card| {
            let priority = match card.status {
                Status::Working => 0,
                Status::Blocked => 1,
                Status::Idle => 2,
                Status::Done => 3,
                Status::Unknown => 4,
                Status::Stale => 5,
            };
            (priority, card.machine, card.name, card.id)
        });
        View {
            demo,
            agents,
            widgets: self.widgets(Utc::now().date_naive(), budgets),
            rates: rates.into_values().collect(),
        }
    }

    fn widgets(&self, today: chrono::NaiveDate, budgets: &[[Option<u64>; 2]; 3]) -> Vec<Widget> {
        let month_start = today.with_day(1).unwrap_or(today);
        [
            ("overall", None),
            ("claude", Some(Provider::Claude)),
            ("codex", Some(Provider::Codex)),
        ]
        .into_iter()
        .zip(budgets)
        .map(|((label, filter), &[daily_budget, monthly_budget])| {
            let mut combined = BTreeMap::new();
            for daily in self.ledger.values() {
                for (provider, days) in daily {
                    if filter.map_or(*provider != Provider::Openbot, |needed| needed == *provider) {
                        for (day, tokens) in days {
                            let count: &mut u64 = combined.entry(*day).or_default();
                            *count = count.saturating_add(*tokens);
                        }
                    }
                }
            }
            let month = combined
                .range(month_start..=today)
                .map(|(_, tokens)| *tokens)
                .reduce(u64::saturating_add);
            let week = (0..7)
                .rev()
                .map(|offset| {
                    today
                        .checked_sub_days(Days::new(offset))
                        .and_then(|day| combined.get(&day).copied())
                })
                .collect();
            Widget {
                label,
                today: combined.get(&today).copied(),
                month,
                week,
                daily_budget,
                monthly_budget,
            }
        })
        .collect()
    }
}

fn prune_ledger(ledger: &mut Ledger, today: chrono::NaiveDate) {
    let cutoff = today
        .checked_sub_days(Days::new(RETENTION_DAYS))
        .unwrap_or(today);
    ledger.retain(|_, daily| {
        daily.retain(|provider, days| {
            days.retain(|day, _| *day >= cutoff && *day <= today);
            *provider != Provider::Openbot && !days.is_empty()
        });
        !daily.is_empty()
    });
}

fn persist(path: &Path, ledger: &Ledger) -> Result<()> {
    let temp = path.with_extension("json.tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    serde_json::to_writer(&mut file, ledger)?;
    file.flush()?;
    file.sync_all()?;
    fs::rename(temp, path)?;
    Ok(())
}

fn authorized(request: &Request, expected: &[u8]) -> bool {
    let mut headers = request
        .headers()
        .iter()
        .filter(|header| header.field.equiv("Authorization"));
    let actual = headers
        .next()
        .and_then(|header| header.value.as_str().split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.as_bytes());
    let Some(actual) = actual.filter(|token| token.len() <= config::MAX_TOKEN_BYTES) else {
        return false;
    };
    let mut left = [0; config::MAX_TOKEN_BYTES];
    let mut right = [0; config::MAX_TOKEN_BYTES];
    left[..actual.len()].copy_from_slice(actual);
    right[..expected.len()].copy_from_slice(expected);
    headers.next().is_none()
        && bool::from(left.ct_eq(&right) & (actual.len() as u64).ct_eq(&(expected.len() as u64)))
}

fn valid(snapshot: &Snapshot) -> bool {
    let fits = |text: &str, max| text.chars().take(max + 1).count() <= max;
    !snapshot.machine.is_empty()
        && snapshot.machine.len() <= 80
        && snapshot
            .machine
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        && snapshot.rates.len() <= 4
        && [RateProvider::Claude, RateProvider::Codex]
            .into_iter()
            .all(|provider| {
                snapshot
                    .rates
                    .iter()
                    .filter(|rate| rate.provider == provider)
                    .count()
                    <= 2
            })
        && snapshot
            .recount_days
            .is_none_or(|days| (1..=crate::model::MAX_RECOUNT_DAYS).contains(&days))
        && snapshot.full_recount.len() <= 2
        && snapshot
            .full_recount
            .iter()
            .all(|provider| *provider != Provider::Openbot && snapshot.daily.contains_key(provider))
        && snapshot
            .daily
            .values()
            .all(|days| days.len() <= RETENTION_DAYS as usize + 1)
        && snapshot.agents.as_ref().is_none_or(|agents| {
            let mut ids = std::collections::HashSet::new();
            agents.len() <= MAX_AGENTS
                && agents.iter().all(|agent| {
                    !agent.id.is_empty()
                        && ids.insert(&agent.id)
                        && agent.origin != Provider::Other
                        && fits(&agent.id, MAX_AGENT_ID)
                        && fits(&agent.name, MAX_LABEL)
                        && [&agent.project, &agent.model]
                            .into_iter()
                            .flatten()
                            .all(|text| fits(text, MAX_LABEL))
                        && [&agent.doing, &agent.prompt]
                            .into_iter()
                            .flatten()
                            .all(|text| fits(text, MAX_SHARED_TEXT))
                })
        })
}

fn ingest(
    request: &mut Request,
    token: Option<&[u8]>,
    state: &mut State,
    file: &Path,
) -> (u16, &'static str) {
    use std::io::Read;
    let Some(token) = token else {
        return (405, "Demo is read only");
    };
    if !authorized(request, token) {
        return (401, "Unauthorized");
    }
    if request.body_length().is_some_and(|size| size > MAX_BODY) {
        return (413, "Snapshot too large");
    }
    let mut body = Vec::new();
    if request
        .as_reader()
        .take(MAX_BODY as u64 + 1)
        .read_to_end(&mut body)
        .is_err()
    {
        return (400, "Could not read snapshot");
    }
    if body.len() > MAX_BODY {
        return (413, "Snapshot too large");
    }
    let Ok(snapshot) = serde_json::from_slice::<Snapshot>(&body) else {
        return (400, "Invalid snapshot");
    };
    if !valid(&snapshot) {
        return (400, "Invalid snapshot");
    }
    if !state.ingest(snapshot, Instant::now(), file) {
        return (400, "Machine limit reached");
    }
    (204, "")
}

fn respond(request: Request, status: u16, mime: &str, body: impl Into<Vec<u8>>) {
    let mut response = Response::from_data(body).with_status_code(StatusCode(status));
    for (name, value) in [
        ("Content-Type", mime),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("Referrer-Policy", "no-referrer"),
        ("X-Frame-Options", "DENY"),
        (
            "Content-Security-Policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
        ),
    ] {
        if let Ok(header) = Header::from_bytes(name, value) {
            response.add_header(header);
        }
    }
    let _ = request.respond(response);
}

fn static_resource(method: &Method, path: &str) -> Option<(&'static str, &'static str)> {
    match (method, path) {
        (&Method::Get | &Method::Head, "/") => {
            Some(("text/html; charset=utf-8", include_str!("../ui/index.html")))
        }
        (&Method::Get | &Method::Head, "/app.css") => {
            Some(("text/css; charset=utf-8", include_str!("../ui/app.css")))
        }
        (&Method::Get | &Method::Head, "/app.js") => Some((
            "text/javascript; charset=utf-8",
            include_str!("../ui/app.js"),
        )),
        (&Method::Get | &Method::Head, "/healthz") => Some(("text/plain; charset=utf-8", "ok\n")),
        _ => None,
    }
}

fn receive_or_retry(result: io::Result<Option<Request>>, retry: impl FnOnce()) -> Option<Request> {
    result.unwrap_or_else(|_| {
        retry();
        None
    })
}

fn respond_agent(request: Request, state: &State, now: Instant, expiry: Expiry) {
    let plain = "text/plain; charset=utf-8";
    let query = request.url().split_once('?').map_or("", |(_, query)| query);
    let params: BTreeMap<_, _> = url::form_urlencoded::parse(query.as_bytes()).collect();
    let detail = params
        .get("machine")
        .zip(params.get("id"))
        .and_then(|(machine, id)| state.detail(machine, id, now, expiry));
    match detail.map(|detail| serde_json::to_vec(&detail)) {
        Some(Ok(body)) => respond(request, 200, "application/json", body),
        Some(Err(_)) => respond(request, 500, plain, "Could not encode agent"),
        None => respond(request, 404, plain, "Not found"),
    }
}

pub fn run(demo: bool) -> Result<()> {
    let token = if demo { None } else { Some(config::token()?) };
    let expiry = Expiry {
        stale: Duration::from_secs(config::number("STALE_SECS", 20)?),
        drop: Duration::from_secs(config::number("DROP_SECS", 120)?),
    };
    if expiry.stale.is_zero() || expiry.drop <= expiry.stale {
        return Err("Set 0 < BOT_DECK_STALE_SECS < BOT_DECK_DROP_SECS".into());
    }
    let mut budgets = [[None; 2]; 3];
    for (index, provider) in ["OVERALL", "CLAUDE"].into_iter().enumerate() {
        for (period, slot) in ["DAILY", "MONTHLY"].into_iter().zip(&mut budgets[index]) {
            let value = config::number(&format!("{provider}_{period}_BUDGET"), 0)?;
            *slot = (value > 0).then_some(value);
        }
    }
    let directory = PathBuf::from(config::get("DATA_DIR").unwrap_or_else(|| "data".into()));
    let file = directory.join("daily.json");
    let mut state = if demo {
        budgets = [
            [Some(15_000_000), Some(450_000_000)],
            [Some(10_000_000), Some(300_000_000)],
            [None, None],
        ];
        demo_state()
    } else {
        fs::create_dir_all(directory)?;
        let mut ledger = match File::open(&file) {
            Ok(file) => serde_json::from_reader(file).map_err(|_| "Invalid daily totals file")?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ledger::new(),
            Err(_) => return Err("Could not open daily totals file".into()),
        };
        prune_ledger(&mut ledger, Utc::now().date_naive());
        if ledger.len() > MAX_MACHINES {
            return Err("Daily ledger exceeds the machine limit".into());
        }
        State {
            ledger,
            ..State::default()
        }
    };
    let bind = config::get("BIND").unwrap_or_else(|| "127.0.0.1:8787".into());
    let server = Server::http(bind).map_err(|_| "Could not bind BOT_DECK_BIND")?;
    eprintln!(
        "bot-deck: dashboard listening{}",
        if demo { " (demo)" } else { "" }
    );
    loop {
        let request = receive_or_retry(server.recv_timeout(Duration::from_secs(1)), || {
            eprintln!("bot-deck: HTTP receive failed; retrying");
            std::thread::sleep(Duration::from_secs(1));
        });
        let now = Instant::now();
        if demo {
            for machine in state.machines.values_mut() {
                machine.received = Some(now);
                if let Some((received, _)) = &mut machine.discovery {
                    *received = now;
                }
            }
        }
        state.expire(now, expiry);
        let Some(mut request) = request else { continue };
        let plain = "text/plain; charset=utf-8";
        let route = request.url().split('?').next().unwrap_or_default();
        if let Some((mime, body)) = static_resource(request.method(), route) {
            respond(request, 200, mime, body);
            continue;
        }
        match (request.method(), route) {
            (&Method::Get, "/api/state") => {
                let view = state.view(now, expiry, &budgets, demo);
                match serde_json::to_vec(&view) {
                    Ok(body) => respond(request, 200, "application/json", body),
                    Err(_) => respond(request, 500, plain, "Could not encode state"),
                }
            }
            (&Method::Get, "/api/agent") => {
                respond_agent(request, &state, now, expiry);
            }
            (&Method::Post, "/api/ingest") => {
                let (status, message) = ingest(
                    &mut request,
                    token.as_deref().map(str::as_bytes),
                    &mut state,
                    &file,
                );
                respond(request, status, plain, message);
            }
            _ => respond(request, 404, plain, "Not found"),
        }
    }
}

fn demo_state() -> State {
    let agents = [
        (
            "Atlas",
            Provider::Openbot,
            Status::Working,
            "sample-docs",
            62,
            "writing",
        ),
        (
            "Pixel",
            Provider::Openbot,
            Status::Working,
            "sample-app",
            89,
            "bash",
        ),
        (
            "Fern",
            Provider::Claude,
            Status::Blocked,
            "sample-api",
            41,
            "review",
        ),
        (
            "Bolt",
            Provider::Openbot,
            Status::Idle,
            "sample-app",
            18,
            "",
        ),
        (
            "Quartz",
            Provider::Openbot,
            Status::Idle,
            "sample-site",
            6,
            "",
        ),
        ("Echo", Provider::Codex, Status::Idle, "sample-cli", 33, ""),
        (
            "Nova",
            Provider::Openbot,
            Status::Done,
            "sample-docs",
            9,
            "",
        ),
    ]
    .into_iter()
    .map(|(name, origin, status, project, percent, doing)| Agent {
        id: name.to_lowercase(),
        name: name.into(),
        origin,
        status,
        project: Some(project.into()),
        doing: (!doing.is_empty()).then(|| doing.into()),
        prompt: Some("Add tests for the parser.".into()),
        model: Some("fictional-v1".into()),
        context: Some(percent * 10_000),
        window: Some(1_000_000),
        output: Some(1_200_000),
        cache_read: Some(410_000_000),
        turns: Some(212),
        cost: Some(38.20),
    })
    .collect();
    let today = Utc::now().date_naive();
    let daily = [
        (Provider::Claude, [64, 20, 44, 72, 28, 60, 48]),
        (Provider::Codex, [31, 18, 34, 36, 26, 28, 21]),
    ]
    .into_iter()
    .map(|(provider, values)| {
        (
            provider,
            values
                .into_iter()
                .enumerate()
                .filter_map(|(offset, units)| {
                    Some((
                        today.checked_sub_days(Days::new(offset as u64))?,
                        units * 100_000,
                    ))
                })
                .collect(),
        )
    })
    .collect();
    let now = Instant::now();
    let unix = Utc::now().timestamp();
    State {
        machines: BTreeMap::from([(
            "demo-node".into(),
            Machine {
                discovery: Some((now, agents)),
                received: Some(now),
                rates: [
                    (RateProvider::Claude, 300, 38., 106 * 60),
                    (RateProvider::Claude, 10080, 24., 4 * 86400),
                    (RateProvider::Codex, 300, 62., 134 * 60),
                    (RateProvider::Codex, 10080, 47., 3 * 86400),
                ]
                .into_iter()
                .map(|(provider, window_minutes, used_percent, delay)| Rate {
                    provider,
                    window_minutes,
                    used_percent,
                    resets_at: Some(unix + delay),
                })
                .collect(),
            },
        )]),
        ledger: BTreeMap::from([("demo-node".into(), daily)]),
        persist_pending: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpStream,
    };

    #[test]
    fn state_marks_stale_then_drops() {
        let mut state = demo_state();
        let now = state.machines["demo-node"].received.unwrap();
        let expiry = Expiry {
            stale: Duration::from_secs(5),
            drop: Duration::from_secs(10),
        };
        let budgets = [[None; 2]; 3];
        assert_eq!(state.view(now, expiry, &budgets, false).agents.len(), 7);
        assert!(
            state
                .view(now + expiry.stale, expiry, &budgets, false)
                .agents
                .iter()
                .all(|a| a.status == Status::Stale)
        );
        state.expire(now + expiry.drop, expiry);
        assert!(state.machines.is_empty());
        assert!(!state.ledger.is_empty());
    }

    const TEST_TOKEN: &[u8] = b"synthetic-token";

    fn request(headers: &str, body: &[u8]) -> (u16, &'static str) {
        request_with_ledger(headers, body, PathBuf::from("unused-test-file"))
    }

    fn request_with_ledger(headers: &str, body: &[u8], file: PathBuf) -> (u16, &'static str) {
        let server = Server::http((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut stream = TcpStream::connect(server.server_addr().to_ip().unwrap()).unwrap();
        let handler = std::thread::spawn(move || {
            let mut request = server.recv().unwrap();
            let result = ingest(&mut request, Some(TEST_TOKEN), &mut State::default(), &file);
            respond(request, result.0, "text/plain", result.1);
            result
        });
        write!(
            stream,
            "POST /api/ingest HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{headers}\r\n"
        )
        .unwrap();
        stream.write_all(body).unwrap();
        let mut first = String::new();
        BufReader::new(stream).read_line(&mut first).unwrap();
        let (status, message) = handler.join().unwrap();
        assert!(first.contains(&format!(" {status} ")), "{first}");
        (status, message)
    }

    #[test]
    fn ingest_requires_valid_bearer() {
        let body = br#"{"machine":"test","agents":[],"daily":{},"rates":[]}"#;
        for (authorization, expected) in [
            ("", 401),
            ("Authorization: Bearer wrong-token\r\n", 401),
            (
                "Authorization: Bearer synthetic-token\r\nAuthorization: Bearer synthetic-token\r\n",
                401,
            ),
            ("Authorization: Bearer synthetic-token\r\n", 204),
        ] {
            let headers = format!("{authorization}Content-Length: {}\r\n", body.len());
            assert_eq!(request(&headers, body).0, expected);
        }
    }

    #[test]
    fn ingest_rejects_oversized_fixed_length_and_chunked_bodies() {
        let body = vec![b' '; MAX_BODY + 1];
        let auth = "Authorization: Bearer synthetic-token\r\n";
        let fixed = format!("{auth}Content-Length: {}\r\n", body.len());
        assert_eq!(request(&fixed, &body).0, 413);

        let headers = format!("{auth}Transfer-Encoding: chunked\r\n");
        let mut chunk = format!("{:x}\r\n", body.len()).into_bytes();
        chunk.extend_from_slice(&body);
        chunk.extend_from_slice(b"\r\n0\r\n\r\n");
        assert_eq!(request(&headers, &chunk).0, 413);
    }

    #[test]
    fn ingest_persists_daily_high_water_marks_across_retries_and_machines() {
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("test-ledger-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("daily.json");
        let mut state = State::default();
        let day = Utc::now().date_naive();
        let now = Instant::now();
        for (machine, tokens) in [
            ("dev-node", 20),
            ("dev-node", 20),
            ("dev-node", 15),
            ("dev-node", 25),
            ("other-node", 5),
        ] {
            assert!(state.ingest(
                Snapshot {
                    machine: machine.into(),
                    agents: None,
                    full_recount: Vec::new(),
                    recount_days: None,
                    rates: Vec::new(),
                    daily: BTreeMap::from([(Provider::Claude, BTreeMap::from([(day, tokens)]),)]),
                },
                now,
                &file,
            ));
        }
        let stored: Ledger = serde_json::from_reader(File::open(&file).unwrap()).unwrap();
        fs::remove_file(file).unwrap();
        fs::remove_dir(folder).unwrap();
        assert_eq!(stored, state.ledger);
        assert_eq!(stored["dev-node"][&Provider::Claude][&day], 25);
        assert_eq!(state.widgets(day, &[[None; 2]; 3])[0].today, Some(30));
    }

    #[test]
    fn month_rollover_leaves_previous_days_in_the_week_only() {
        let feb = chrono::NaiveDate::from_ymd_opt(2026, 2, 1).unwrap();
        let jan = feb.pred_opt().unwrap();
        let state = State {
            ledger: BTreeMap::from([(
                "dev-node".into(),
                BTreeMap::from([
                    (Provider::Claude, BTreeMap::from([(jan, 12), (feb, 5)])),
                    (Provider::Codex, BTreeMap::from([(jan, 3)])),
                ]),
            )]),
            ..State::default()
        };
        let budgets = [[None; 2]; 3];
        assert_eq!(state.widgets(jan, &budgets)[0].month, Some(15));
        let widgets = state.widgets(feb, &budgets);
        assert_eq!(widgets[0].today, Some(5));
        assert_eq!(widgets[0].month, Some(5));
        assert_eq!(widgets[0].week[5..], [Some(15), Some(5)]);
        assert_eq!(widgets[2].month, None);
        assert!(
            widgets
                .iter()
                .all(|w| w.daily_budget.is_none() && w.monthly_budget.is_none())
        );
    }
    fn empty_snapshot(machine: String) -> Snapshot {
        Snapshot {
            machine,
            agents: Some(Vec::new()),
            daily: Daily::new(),
            full_recount: Vec::new(),
            recount_days: None,
            rates: Vec::new(),
        }
    }

    #[test]
    fn oversized_structured_snapshot_is_rejected_with_400() {
        let mut agent = demo_state()
            .machines
            .remove("demo-node")
            .unwrap()
            .discovery
            .unwrap()
            .1
            .remove(0);
        let mut snapshot = empty_snapshot("dev-node".into());
        snapshot.agents = Some(
            (0..=MAX_AGENTS)
                .map(|index| Agent {
                    id: index.to_string(),
                    ..agent.clone()
                })
                .collect(),
        );
        let body = serde_json::to_vec(&snapshot).unwrap();
        let headers = format!(
            "Authorization: Bearer synthetic-token\r\nContent-Length: {}\r\n",
            body.len()
        );
        assert_eq!(request(&headers, &body).0, 400);
        agent.name = "x".repeat(MAX_LABEL + 1);
        snapshot.agents = Some(vec![agent.clone()]);
        assert!(!valid(&snapshot));
        agent.name = "x".repeat(MAX_LABEL);
        agent.prompt = Some("x".repeat(MAX_SHARED_TEXT + 1));
        snapshot.agents = Some(vec![agent.clone()]);
        assert!(!valid(&snapshot));
        agent.prompt = None;
        snapshot.agents = Some(vec![agent]);
        assert!(valid(&snapshot));
        snapshot.rates = vec![
            Rate {
                provider: RateProvider::Codex,
                used_percent: 1.,
                window_minutes: 300,
                resets_at: None
            };
            3
        ];
        assert!(!valid(&snapshot));
    }

    #[test]
    fn machine_capacity_counts_live_and_ledger_aliases_and_prunes_empty_entries() {
        let now = Instant::now();
        let mut state = State::default();
        let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("capacity-ledger-{}.json", std::process::id()));
        state.ledger.insert(
            "empty".into(),
            BTreeMap::from([(Provider::Claude, BTreeMap::new())]),
        );
        for index in 0..MAX_MACHINES {
            assert!(state.ingest(empty_snapshot(format!("node-{index}")), now, &file));
        }
        assert!(state.ledger.is_empty());
        assert!(!state.ingest(empty_snapshot("overflow".into()), now, &file));
        assert!(state.ingest(empty_snapshot("node-1".into()), now, &file));
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn persistence_failure_accepts_live_state_and_retries_pending_totals() {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("failure-{}", std::process::id()));
        let ledger_path = directory.join("daily.json");
        let now = Instant::now();
        let state = demo_state();
        let machine = &state.machines["demo-node"];
        let snapshot = Snapshot {
            machine: "dev-node".into(),
            agents: Some(machine.discovery.as_ref().unwrap().1.clone()),
            daily: state.ledger["demo-node"].clone(),
            full_recount: Vec::new(),
            recount_days: None,
            rates: Vec::new(),
        };
        let body = serde_json::to_vec(&snapshot).unwrap();
        let headers = format!(
            "Authorization: Bearer synthetic-token\r\nContent-Length: {}\r\n",
            body.len()
        );
        assert_eq!(
            request_with_ledger(&headers, &body, ledger_path.clone()).0,
            204
        );
        let mut live = State::default();
        assert!(live.ingest(snapshot, now, &ledger_path));
        assert!(live.persist_pending);
        assert_eq!(
            live.machines["dev-node"]
                .discovery
                .as_ref()
                .unwrap()
                .1
                .len(),
            7
        );
        assert!(!live.ledger["dev-node"].is_empty());
        fs::create_dir_all(&directory).unwrap();
        assert!(live.ingest(
            Snapshot {
                agents: None,
                ..empty_snapshot("dev-node".into())
            },
            now,
            &ledger_path
        ));
        assert!(!live.persist_pending);
        let stored: Ledger = serde_json::from_reader(File::open(&ledger_path).unwrap()).unwrap();
        assert_eq!(stored, live.ledger);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn state_cards_exclude_detail_and_stale_machines_do_not_supply_rates() {
        let state = demo_state();
        let now = state.machines["demo-node"].received.unwrap();
        let expiry = Expiry {
            stale: Duration::from_secs(5),
            drop: Duration::from_secs(10),
        };
        let fresh = state.view(now, expiry, &[[None; 2]; 3], true);
        let card = serde_json::to_value(&fresh.agents[0]).unwrap();
        for detail_key in ["prompt", "model", "output", "project", "doing"] {
            assert!(card.get(detail_key).is_none());
        }
        assert_eq!(fresh.rates.len(), 4);
        assert!(
            state
                .view(now + expiry.stale, expiry, &[[None; 2]; 3], true)
                .rates
                .is_empty()
        );
        let detail = state
            .detail("demo-node", "atlas", now + expiry.stale, expiry)
            .unwrap();
        assert_eq!(detail.agent.status, Status::Stale);
        assert!(detail.agent.prompt.is_some());
        assert!(
            state
                .detail("demo-node", "atlas", now + expiry.drop, expiry)
                .is_none()
        );
    }

    #[test]
    fn head_supports_dashboard_and_health_with_get_metadata() {
        for path in ["/", "/healthz", "/app.css", "/app.js"] {
            assert_eq!(
                static_resource(&Method::Head, path),
                static_resource(&Method::Get, path)
            );
            assert!(static_resource(&Method::Head, path).is_some());
        }
    }
    #[test]
    fn transient_receive_error_retries_and_leaves_later_requests_usable() {
        let mut attempts = 0;
        assert!(
            receive_or_retry(Err(io::ErrorKind::Interrupted.into()), || attempts += 1).is_none()
        );
        assert_eq!(attempts, 1);
        assert!(receive_or_retry(Ok(None), || attempts += 1).is_none());
        let request = tiny_http::TestRequest::new().with_path("/healthz").into();
        let resumed = receive_or_retry(Ok(Some(request)), || attempts += 1).unwrap();
        assert_eq!(resumed.url(), "/healthz");
        assert_eq!(attempts, 1);
    }
    #[test]
    fn steady_state_and_legacy_markers_never_lower_daily_totals() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("steady-state-{}.json", std::process::id()));
        let now = Instant::now();
        let today = Utc::now().date_naive();
        let older = today - Days::new(31);
        let initial = BTreeMap::from([
            (
                Provider::Claude,
                BTreeMap::from([(today, 100), (older, 50)]),
            ),
            (Provider::Codex, BTreeMap::from([(today, 30)])),
        ]);
        let mut state = State::default();
        let mut snapshot = empty_snapshot("test".into());
        snapshot.daily = initial.clone();
        assert!(state.ingest(snapshot.clone(), now, &path));
        snapshot.daily = BTreeMap::from([
            (Provider::Claude, BTreeMap::from([(today, 0), (older, 20)])),
            (Provider::Codex, BTreeMap::from([(today, 10)])),
        ]);
        assert!(state.ingest(snapshot.clone(), now, &path));
        assert_eq!(state.ledger["test"], initial);
        snapshot.full_recount = vec![Provider::Claude, Provider::Codex];
        assert!(state.ingest(snapshot, now, &path));
        assert_eq!(state.ledger["test"], initial);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn authoritative_recount_only_lowers_named_recent_positive_days_and_is_idempotent() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("recount-{}.json", std::process::id()));
        let now = Instant::now();
        let today = Utc::now().date_naive();
        let omitted = today.pred_opt().unwrap();
        let zero = today - Days::new(2);
        let old_day = today - Days::new(14);
        let mut state = State::default();
        let mut old = empty_snapshot("test".into());
        old.daily = BTreeMap::from([
            (
                Provider::Claude,
                BTreeMap::from([(today, 100), (omitted, 9), (zero, 10), (old_day, 70)]),
            ),
            (Provider::Codex, BTreeMap::from([(today, 50)])),
        ]);
        assert!(state.ingest(old, now, &path));
        let mut recount = empty_snapshot("test".into());
        recount.daily = BTreeMap::from([
            (
                Provider::Claude,
                BTreeMap::from([(today, 40), (zero, 0), (old_day, 50)]),
            ),
            (Provider::Codex, BTreeMap::from([(today, 5)])),
        ]);
        recount.full_recount = vec![Provider::Claude];
        recount.recount_days = Some(14);
        assert!(valid(&recount));
        assert!(state.ingest(recount.clone(), now, &path));
        let ledger = state.ledger.clone();
        assert!(state.ingest(recount, now, &path));
        assert_eq!(state.ledger, ledger);
        assert_eq!(
            ledger["test"][&Provider::Claude],
            BTreeMap::from([(today, 40), (omitted, 9), (zero, 10), (old_day, 70)])
        );
        assert_eq!(ledger["test"][&Provider::Codex][&today], 50);
        assert_eq!(
            serde_json::from_reader::<_, Ledger>(File::open(&path).unwrap()).unwrap(),
            ledger
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn missing_agent_does_not_echo_query_inputs() {
        let server = Server::http((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut client = TcpStream::connect(server.server_addr().to_ip().unwrap()).unwrap();
        let handler = std::thread::spawn(move || {
            respond_agent(
                server.recv().unwrap(),
                &State::default(),
                Instant::now(),
                Expiry {
                    stale: Duration::from_secs(5),
                    drop: Duration::from_secs(10),
                },
            );
        });
        client.write_all(b"GET /api/agent?machine=untrusted-machine&id=%3Cuntrusted-input%3E HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
        let mut response = String::new();
        std::io::Read::read_to_string(&mut client, &mut response).unwrap();
        handler.join().unwrap();
        assert!(response.starts_with("HTTP/1.1 404 "));
        assert_eq!(response.split_once("\r\n\r\n").unwrap().1, "Not found");
        assert!(!response.contains("untrusted"));
    }
    #[test]
    fn rate_state_merges_by_provider_and_window_and_defaults_legacy_rates_to_codex() {
        let mut state = State::default();
        let instant = Instant::now();
        let unix = Utc::now().timestamp();
        let rate = |provider, used_percent, window_minutes, reset| Rate {
            provider,
            used_percent,
            window_minutes,
            resets_at: Some(reset),
        };
        let legacy: Rate = serde_json::from_value(serde_json::json!({
            "used_percent": 61.0, "window_minutes": 300, "resets_at": unix + 60,
        }))
        .unwrap();
        assert_eq!(legacy.provider, RateProvider::Codex);
        state.machines.insert(
            "first".into(),
            Machine {
                received: Some(instant),
                rates: vec![
                    legacy,
                    rate(RateProvider::Claude, 40., 300, unix + 120),
                    rate(RateProvider::Claude, 89., 10080, unix + 180),
                    rate(RateProvider::Codex, 95., 10080, unix - 1),
                ],
                ..Machine::default()
            },
        );
        state.machines.insert(
            "second".into(),
            Machine {
                received: Some(instant),
                rates: vec![
                    rate(RateProvider::Claude, 50., 300, unix + 240),
                    rate(RateProvider::Codex, 30., 300, unix + 360),
                    rate(RateProvider::Codex, 32., 10080, unix + 480),
                ],
                ..Machine::default()
            },
        );
        let view = state.view(
            instant,
            Expiry {
                stale: Duration::from_secs(20),
                drop: Duration::from_secs(120),
            },
            &[[None; 2]; 3],
            false,
        );
        assert_eq!(
            serde_json::to_value(view.rates).unwrap(),
            serde_json::json!([
                {"provider":"claude", "used_percent":50., "window_minutes":300, "resets_at":unix + 240},
                {"provider":"claude", "used_percent":89., "window_minutes":10080, "resets_at":unix + 180},
                {"provider":"codex", "used_percent":61., "window_minutes":300, "resets_at":unix + 60},
                {"provider":"codex", "used_percent":32., "window_minutes":10080, "resets_at":unix + 480},
            ])
        );
    }
    #[test]
    fn other_provider_contributes_only_to_overall_widget() {
        let today = Utc::now().date_naive();
        let state = State {
            ledger: BTreeMap::from([(
                "fixture".into(),
                BTreeMap::from([
                    (Provider::Claude, BTreeMap::from([(today, 5)])),
                    (Provider::Codex, BTreeMap::from([(today, 6)])),
                    (Provider::Other, BTreeMap::from([(today, 7)])),
                ]),
            )]),
            ..State::default()
        };
        let widgets = state.widgets(today, &[[None; 2]; 3]);
        assert_eq!(
            widgets
                .iter()
                .map(|widget| (widget.label, widget.today))
                .collect::<Vec<_>>(),
            [
                ("overall", Some(18)),
                ("claude", Some(5)),
                ("codex", Some(6))
            ]
        );
    }
    #[test]
    fn state_orders_cards_by_effective_status_machine_name_and_id() {
        let mut state = demo_state();
        let now = state.machines["demo-node"].received.unwrap();
        let sample = state.machines["demo-node"].discovery.as_ref().unwrap().1[0].clone();
        for (machine, age, cards) in [
            (
                "a",
                0,
                vec![
                    ("unknown", "A", Status::Unknown),
                    ("later", "Z", Status::Working),
                    ("second", "P", Status::Working),
                    ("first", "P", Status::Working),
                    ("done", "A", Status::Done),
                ],
            ),
            (
                "b",
                0,
                vec![
                    ("idle", "A", Status::Idle),
                    ("blocked", "A", Status::Blocked),
                    ("working", "A", Status::Working),
                ],
            ),
            ("0", 6, vec![("stale", "A", Status::Working)]),
        ] {
            let cards = cards
                .into_iter()
                .map(|(id, name, status)| Agent {
                    id: id.into(),
                    name: name.into(),
                    status,
                    ..sample.clone()
                })
                .collect();
            state.machines.insert(
                machine.into(),
                Machine {
                    discovery: Some((now - Duration::from_secs(age), cards)),
                    ..Machine::default()
                },
            );
        }
        state.machines.remove("demo-node");
        let expiry = Expiry {
            stale: Duration::from_secs(5),
            drop: Duration::from_secs(10),
        };
        let ordered = |state: &State| {
            state
                .view(now, expiry, &[[None; 2]; 3], false)
                .agents
                .into_iter()
                .map(|card| card.id.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ordered(&state),
            [
                "first", "second", "later", "working", "blocked", "idle", "done", "unknown",
                "stale"
            ]
        );
        state
            .machines
            .get_mut("a")
            .unwrap()
            .discovery
            .as_mut()
            .unwrap()
            .1
            .reverse();
        assert_eq!(
            ordered(&state),
            [
                "first", "second", "later", "working", "blocked", "idle", "done", "unknown",
                "stale"
            ]
        );
    }
}
