mod openbot;

use crate::{
    config::{self, Result},
    model::{
        Agent, Daily, MAX_AGENTS, MAX_LABEL, MAX_SHARED_TEXT, Price, Provider, RETENTION_DAYS,
        Rate, Snapshot, Status, Usage, recount_cutoff,
    },
    statusline,
};
use chrono::{DateTime, Days, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime},
};

trait Source {
    fn name(&self) -> &'static str;
    fn read(&mut self, report: &mut Report) -> Result<()>;
}

#[derive(Default)]
struct Report {
    panes: Option<Vec<Pane>>,
    sessions: Vec<Session>,
    daily: Daily,
    claude_files: usize,
    subagent_files: usize,
    complete_daily: Vec<Provider>,
    claude_rates: Vec<Rate>,
    claude_session_ids: HashSet<String>,
    codex_session_ids: HashSet<String>,
    openbot_agents: Option<Vec<Agent>>,
}

#[derive(Deserialize)]
struct Pane {
    agent: Provider,
    name: Option<String>,
    #[serde(default)]
    agent_status: Status,
    cwd: PathBuf,
    pane_id: Value,
    workspace_id: Value,
    terminal_id: Option<Value>,
    terminal_title_stripped: Option<String>,
    agent_session: Option<SessionRef>,
    #[serde(skip)]
    process: Option<u64>,
    #[serde(skip)]
    occupant_id: Option<String>,
    #[serde(skip)]
    not_before: Option<SystemTime>,
}

#[derive(Deserialize)]
struct SessionRef {
    value: String,
}

#[derive(Deserialize)]
struct HerdrEnvelope {
    result: HerdrResult,
}

#[derive(Deserialize)]
struct HerdrResult {
    snapshot: HerdrSnapshot,
}

#[derive(Deserialize)]
struct HerdrSnapshot {
    agents: Vec<Value>,
}

fn parse_herdr(bytes: &[u8]) -> Result<Vec<Pane>> {
    let envelope: HerdrEnvelope = serde_json::from_slice(bytes)?;
    Ok(envelope
        .result
        .snapshot
        .agents
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<Pane>(entry).ok())
        .filter(|pane| matches!(pane.agent, Provider::Claude | Provider::Codex))
        .collect())
}

fn parse_process_info(bytes: &[u8]) -> Result<Option<u64>> {
    #[derive(Deserialize)]
    struct Envelope {
        result: ProcessResult,
    }

    #[derive(Deserialize)]
    struct ProcessResult {
        process_info: Option<ProcessInfo>,
    }

    #[derive(Deserialize)]
    struct ProcessInfo {
        foreground_process_group_id: Option<u64>,
        shell_pid: Option<u64>,
    }

    let envelope: Envelope = serde_json::from_slice(bytes)?;
    Ok(envelope.result.process_info.and_then(|info| {
        let group = info.foreground_process_group_id?;
        let shell = info.shell_pid?;
        (group > 0 && shell > 0 && group != shell).then_some(group)
    }))
}

fn read_pane_processes(panes: &mut [Pane], mut read: impl FnMut(&Value) -> Result<Option<u64>>) {
    for pane in panes {
        match read(&pane.pane_id) {
            Ok(process) => pane.process = process,
            Err(_) => break,
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
struct PaneHistory {
    last_poll: Option<SystemTime>,
    panes: BTreeMap<String, PaneObservation>,
}

#[derive(Deserialize, Serialize)]
struct PaneObservation {
    first_seen: SystemTime,
    // A new occupant's rollout cannot predate the last successful snapshot.
    not_before: Option<SystemTime>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    agent: Option<Provider>,
    #[serde(default)]
    process: Option<u64>,
    #[serde(default)]
    terminal: Option<Value>,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    waiting_since: Option<SystemTime>,
    #[serde(default)]
    last_seen: Option<SystemTime>,
}

impl PaneObservation {
    fn new(
        pane: &Pane,
        session: Option<String>,
        now: SystemTime,
        last_poll: Option<SystemTime>,
    ) -> Self {
        let birth = match pane.process {
            Some(process) => serde_json::json!(process),
            None => serde_json::json!(
                now.duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ),
        };
        let encoded = serde_json::json!([pane.workspace_id, pane.pane_id, pane.terminal_id, birth])
            .to_string();
        let mut observation = Self {
            first_seen: now,
            not_before: last_poll.filter(|at| *at <= now),
            id: Some(stable_id(encoded.as_bytes())),
            agent: None,
            process: None,
            terminal: None,
            session: None,
            waiting_since: None,
            last_seen: Some(now),
        };
        observation.adopt(pane, session);
        observation
    }

    fn adopt(&mut self, pane: &Pane, session: Option<String>) {
        self.agent = Some(pane.agent);
        self.process = pane.process;
        self.terminal = pane.terminal_id.clone();
        self.session = session;
        self.waiting_since = None;
    }

    fn keep(&mut self, pane: &Pane, session: Option<&str>, now: SystemTime) -> bool {
        if self.process.is_none() {
            self.adopt(pane, session.map(str::to_owned));
            return true;
        }
        if pane.process.is_none() {
            return true;
        }
        if self.process == pane.process {
            self.adopt(pane, session.map(str::to_owned));
            return true;
        }
        let terminal_changed = self
            .terminal
            .as_ref()
            .zip(pane.terminal_id.as_ref())
            .is_some_and(|(old, new)| old != new);
        if terminal_changed && let Some(previous_session) = self.session.as_deref() {
            let waiting_expired = self.waiting_since.is_some_and(|since| {
                now.duration_since(since).unwrap_or_default() >= Duration::from_secs(30)
            });
            if !waiting_expired {
                if session == Some(previous_session) {
                    self.adopt(pane, session.map(str::to_owned));
                    return true;
                }
                if session.is_none() {
                    self.waiting_since.get_or_insert(now);
                    return true;
                }
            }
        }
        false
    }
}

impl PaneHistory {
    fn observe(&mut self, panes: &mut [Pane], now: SystemTime) {
        self.panes.retain(|_, observation| {
            observation.last_seen.is_none_or(|seen| {
                now.duration_since(seen).unwrap_or_default() < Duration::from_secs(30 * 86400)
            })
        });
        for pane in panes {
            let key = pane.key();
            let session = pane
                .agent_session
                .as_ref()
                .map(|session| stable_id(session.value.as_bytes()));
            let previous = self.panes.remove(&key);
            let mut observation = match previous {
                Some(mut observation) => {
                    if observation.keep(pane, session.as_deref(), now) {
                        observation
                    } else {
                        PaneObservation::new(pane, session, now, self.last_poll)
                    }
                }
                None => PaneObservation::new(pane, session, now, self.last_poll),
            };
            pane.occupant_id.clone_from(&observation.id);
            pane.not_before = observation.not_before;
            observation.last_seen = Some(now);
            self.panes.insert(key, observation);
        }
        // A legacy row can seed the first snapshot only if its pane is present.
        self.panes
            .retain(|_, observation| observation.last_seen.is_some());
        self.last_poll = Some(now);
    }

    fn load(path: &Path) -> Result<Self> {
        match File::open(path) {
            Ok(file) => Ok(serde_json::from_reader(file.take(1024 * 1024))?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn save(&self, path: &Path) -> Result<()> {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut options = fs::OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        serde_json::to_writer(options.open(&temp)?, self)?;
        fs::rename(temp, path)?;
        Ok(())
    }
}

fn source_output(command: &mut Command) -> Result<Vec<u8>> {
    const CAP: u64 = 4 * 1024 * 1024;
    const TIMEOUT: Duration = Duration::from_secs(4);
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().ok_or("Missing source stdout")?;
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut output = Vec::new();
        let result = stdout.take(CAP + 1).read_to_end(&mut output);
        let _ = sender.send(result.map(|_| output));
    });
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err("Source command failed".into());
            }
            let output = receiver.recv_timeout(TIMEOUT.saturating_sub(start.elapsed()))??;
            if output.len() as u64 > CAP {
                return Err("Source output exceeds limit".into());
            }
            return Ok(output);
        }
        if start.elapsed() >= TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Source command timed out".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

struct Herdr {
    history: PaneHistory,
    state_path: Option<PathBuf>,
    save_failed: bool,
}

impl Source for Herdr {
    fn name(&self) -> &'static str {
        "herdr"
    }

    fn read(&mut self, report: &mut Report) -> Result<()> {
        let binary = config::get("HERDR_BIN").unwrap_or_else(|| "herdr".into());
        let mut command = Command::new(&binary);
        command.args(["api", "snapshot"]);
        let output = source_output(&mut command)?;
        let mut panes = parse_herdr(&output)?;
        let now = SystemTime::now();
        read_pane_processes(&mut panes, |id| {
            let id = id.as_str().map_or_else(|| id.to_string(), str::to_owned);
            let mut command = Command::new(&binary);
            command.args(["pane", "process-info", "--pane", &id]);
            parse_process_info(&source_output(&mut command)?)
        });
        self.history.observe(&mut panes, now);
        if let Some(path) = &self.state_path {
            let failed = self.history.save(path).is_err();
            if failed && !self.save_failed {
                eprintln!("bot-deck: could not save collector pane history");
            }
            self.save_failed = failed;
        }
        report.panes = Some(panes);
        Ok(())
    }
}

/// Last known cards from one discovery source, reused briefly when that source fails.
#[derive(Default)]
struct Carry {
    cards: Option<(Vec<Agent>, Instant)>,
}

impl Carry {
    fn resolve(
        &mut self,
        fresh: Option<Vec<Agent>>,
        now: Instant,
        window: Duration,
    ) -> Option<Vec<Agent>> {
        if let Some(cards) = fresh {
            self.cards = Some((cards.clone(), now));
            return Some(cards);
        }
        match &self.cards {
            Some((cards, at)) if now.saturating_duration_since(*at) < window => Some(cards.clone()),
            _ => {
                self.cards = None;
                None
            }
        }
    }
}

/// Keeps the server's agent limit, preferring cards that need attention.
fn cap_agents(agents: &mut Vec<Agent>) -> bool {
    if agents.len() <= MAX_AGENTS {
        return false;
    }
    agents.sort_by_key(|agent| !matches!(agent.status, Status::Working | Status::Blocked));
    agents.truncate(MAX_AGENTS);
    true
}

struct ClaudeLimits {
    path: PathBuf,
}

impl Source for ClaudeLimits {
    fn name(&self) -> &'static str {
        "claude-limits"
    }

    fn read(&mut self, report: &mut Report) -> Result<()> {
        report.claude_rates = statusline::read_rates(&self.path, Utc::now().timestamp());
        Ok(())
    }
}

struct Logs {
    root: Option<PathBuf>,
    provider: Provider,
    share_prompts: bool,
    codex_max_age: Duration,
    cache: BTreeMap<PathBuf, LogFile>,
}

#[derive(Clone, Default)]
struct Session {
    provider: Option<Provider>,
    id: Option<String>,
    cwd: Option<PathBuf>,
    model: Option<String>,
    context: Option<u64>,
    window: Option<u64>,
    usage: Option<Usage>,
    turns: Option<u64>,
    prompt: Option<String>,
    title: Option<String>,
    rates: Vec<Rate>,
    rate_at: Option<DateTime<Utc>>,
    modified: Option<SystemTime>,
    started: Option<SystemTime>,
    daily: BTreeMap<chrono::NaiveDate, u64>,
    model_usage: BTreeMap<String, Usage>,
    previous_total: u64,
}

fn short(value: &str) -> String {
    clean(value, MAX_SHARED_TEXT)
}

fn clean(value: &str, limit: usize) -> String {
    value
        .chars()
        .take(limit)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect()
}

fn string(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}

fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    value["timestamp"].as_str()?.parse().ok()
}

fn record(session: &mut Session, at: Option<DateTime<Utc>>, tokens: u64) {
    if let Some(at) = at {
        let total = session.daily.entry(at.date_naive()).or_default();
        *total = total.saturating_add(tokens);
    }
}

const MAX_LINE: usize = 1024 * 1024;

// Read one physical line without allocating more than MAX_LINE. An unfinished
// short line is retried when more bytes arrive; oversized lines stay discarded.
fn read_lines(
    mut reader: impl BufRead,
    cursor: &mut Cursor,
    mut consume: impl FnMut(Value),
) -> std::io::Result<()> {
    let mut line = Vec::new();
    let mut pending = 0usize;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(());
        }
        let newline = available.iter().position(|&byte| byte == b'\n');
        let count = newline.map_or(available.len(), |index| index + 1);
        pending += count;
        if !cursor.discard && pending <= MAX_LINE {
            line.extend_from_slice(&available[..count]);
        } else {
            cursor.discard = true;
        }
        reader.consume(count);
        if cursor.discard || newline.is_some() {
            cursor.offset += pending as u64;
            pending = 0;
        }
        if newline.is_some() {
            if !cursor.discard
                && let Ok(value) = serde_json::from_slice(&line)
            {
                consume(value);
            }
            cursor.discard = false;
            line.clear();
        }
    }
}

#[derive(Default)]
struct Cursor {
    offset: u64,
    discard: bool,
}

#[derive(Default)]
struct LogFile {
    cursor: Cursor,
    source: ParsedLog,
    modified: Option<SystemTime>,
    length: u64,
    identity: Option<(u64, u64)>,
}

#[derive(Default)]
struct ParsedLog {
    claude: ClaudeRecords,
    codex: Session,
}

#[derive(Default)]
struct ClaudeRecords {
    session_ids: HashSet<String>,
    entries: BTreeMap<String, Assistant>,
    days: BTreeSet<chrono::NaiveDate>,
    anonymous: Vec<Assistant>,
    context: Option<Assistant>,
    prompt: Option<String>,
    title: Option<String>,
}

#[derive(Clone)]
struct Assistant {
    usage: Usage,
    model: Option<String>,
    at: Option<DateTime<Utc>>,
}

impl Assistant {
    fn rank(&self) -> (u64, bool, Reverse<Option<DateTime<Utc>>>) {
        (
            self.usage.output_tokens,
            self.at.is_some(),
            Reverse(self.at),
        )
    }
}

impl ClaudeRecords {
    fn read(&mut self, line: Value, share_prompts: bool, subagent: bool) {
        if let Some(id) = line["sessionId"].as_str() {
            self.session_ids.insert(id.into());
        }
        let sidechain = subagent || line["isSidechain"].as_bool() == Some(true);
        match line["type"].as_str() {
            Some("last-prompt") if share_prompts && !sidechain => {
                if let Some(prompt) = line["lastPrompt"].as_str() {
                    self.prompt = Some(short(prompt));
                }
            }
            Some("ai-title") if !sidechain => self.title = line["aiTitle"].as_str().map(short),
            Some("assistant") => {
                let message = &line["message"];
                let Ok(usage) = Usage::deserialize(&message["usage"]) else {
                    return;
                };
                let assistant = Assistant {
                    usage,
                    model: string(message, "model"),
                    at: timestamp(&line),
                };
                if let Some(at) = assistant.at {
                    self.days.insert(at.date_naive());
                }
                if !sidechain
                    && self.context.as_ref().is_none_or(|current| {
                        (
                            assistant.at,
                            assistant.usage.output_tokens,
                            assistant.usage.context(),
                        ) > (
                            current.at,
                            current.usage.output_tokens,
                            current.usage.context(),
                        )
                    })
                {
                    self.context = Some(assistant.clone());
                }
                if let Some(id) = message["id"].as_str() {
                    let entry = self
                        .entries
                        .entry(id.into())
                        .or_insert_with(|| assistant.clone());
                    if assistant.rank() > entry.rank() {
                        *entry = assistant;
                    }
                } else {
                    self.anonymous.push(assistant);
                }
            }
            _ => {}
        }
    }
}

fn claude_session(id: String, files: &[&ClaudeRecords]) -> Session {
    let mut session = Session {
        provider: Some(Provider::Claude),
        id: Some(id),
        ..Session::default()
    };
    let mut messages: BTreeMap<&str, &Assistant> = BTreeMap::new();
    if let Some(context) = files
        .iter()
        .filter_map(|file| file.context.as_ref())
        .max_by_key(|entry| entry.at)
    {
        session.context = Some(context.usage.context());
        session.model = context.model.clone();
    }
    session.prompt = files.iter().find_map(|file| file.prompt.clone());
    session.title = files.iter().find_map(|file| file.title.clone());
    for file in files {
        for (id, assistant) in &file.entries {
            let entry = messages.entry(id).or_insert(assistant);
            if assistant.rank() > entry.rank() {
                *entry = assistant;
            }
        }
    }
    for assistant in messages
        .into_values()
        .chain(files.iter().flat_map(|file| &file.anonymous))
    {
        let usage = assistant.usage;
        if let Some(model) = &assistant.model {
            session
                .model_usage
                .entry(model.clone())
                .or_default()
                .add(usage);
        }
        session.usage.get_or_insert_default().add(usage);
        *session.turns.get_or_insert(0) += 1;
    }
    session
}

fn claude_daily<'a>(
    files: impl Iterator<Item = &'a ClaudeRecords>,
    cutoff: chrono::NaiveDate,
    today: chrono::NaiveDate,
) -> BTreeMap<chrono::NaiveDate, u64> {
    let mut days = BTreeMap::<_, u64>::new();
    let mut messages = BTreeMap::<&str, &Assistant>::new();
    let mut anonymous = Vec::new();
    for file in files {
        for &day in file.days.range(cutoff..=today) {
            days.entry(day).or_default();
        }
        for (id, assistant) in &file.entries {
            let entry = messages.entry(id).or_insert(assistant);
            if assistant.rank() > entry.rank() {
                *entry = assistant;
            }
        }
        anonymous.extend(&file.anonymous);
    }
    for message in messages.into_values().chain(anonymous) {
        if let Some(day) = message.at.map(|at| at.date_naive())
            && let Some(total) = days.get_mut(&day)
        {
            *total = total
                .saturating_add(message.usage.context())
                .saturating_add(message.usage.output_tokens);
        }
    }
    days
}

fn codex_line(session: &mut Session, line: Value, share_prompts: bool) {
    session.provider = Some(Provider::Codex);
    let payload = &line["payload"];
    match line["type"].as_str() {
        Some("session_meta") => {
            session.id = string(payload, "id").or_else(|| string(payload, "session_id"));
            session.cwd = string(payload, "cwd").map(PathBuf::from);
            session.started = payload["timestamp"]
                .as_str()
                .and_then(|value| value.parse::<DateTime<Utc>>().ok())
                .or_else(|| timestamp(&line))
                .map(SystemTime::from);
            session.window = payload["context_window"].as_u64().or(session.window);
        }
        Some("turn_context") => {
            if let Some(model) = string(payload, "model") {
                session.model = Some(model);
            }
            session.window = payload["context_window"].as_u64().or(session.window);
        }
        Some("event_msg") => match payload["type"].as_str() {
            Some("user_message") => {
                *session.turns.get_or_insert(0) += 1;
                if share_prompts {
                    session.prompt = payload["message"].as_str().map(short);
                }
            }
            Some("token_count") => {
                let info = &payload["info"];
                let at = timestamp(&line);
                let rates: Vec<Rate> = ["primary", "secondary"]
                    .into_iter()
                    .filter_map(|key| Rate::deserialize(&payload["rate_limits"][key]).ok())
                    .collect();
                if !rates.is_empty() && at >= session.rate_at {
                    session.rates = rates;
                    session.rate_at = at;
                }
                session.window = info["model_context_window"].as_u64().or(session.window);
                if let Some(input) = info["last_token_usage"]["input_tokens"].as_u64() {
                    session.context = Some(input);
                }
                let Ok(mut usage) = Usage::deserialize(&info["total_token_usage"]) else {
                    return;
                };
                let total = info["total_token_usage"]["total_tokens"]
                    .as_u64()
                    .unwrap_or_else(|| usage.input_tokens.saturating_add(usage.output_tokens));
                record(session, at, total.saturating_sub(session.previous_total));
                session.previous_total = session.previous_total.max(total);
                usage.input_tokens = usage
                    .input_tokens
                    .saturating_sub(usage.cache_read_input_tokens);
                session.usage = Some(usage);
            }
            _ => {}
        },
        _ => {}
    }
}

fn files(root: &Path, depth: u8) -> Result<(Vec<PathBuf>, bool)> {
    // Strip trailing separators before lstat so a symlink root cannot be opened as a directory.
    let root_entry: PathBuf = root.components().collect();
    if fs::symlink_metadata(root_entry)?.is_symlink() {
        return Err("Source root cannot be a symlink".into());
    }
    let mut pending = VecDeque::from([(root.to_path_buf(), 0)]);
    let mut paths = Vec::new();
    let mut complete = true;
    while let Some((dir, level)) = pending.pop_front() {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if level == 0 => return Err(e.into()),
            Err(_) => {
                complete = false;
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                complete = false;
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                complete = false;
                continue;
            };
            if kind.is_dir() && level < depth {
                pending.push_back((entry.path(), level + 1));
            } else if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "jsonl") {
                paths.push(entry.path());
            }
        }
    }
    paths.sort();
    Ok((paths, complete))
}

impl Source for Logs {
    fn name(&self) -> &'static str {
        match self.provider {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Openbot | Provider::Other => "openbot",
        }
    }

    fn read(&mut self, report: &mut Report) -> Result<()> {
        let root = self.root.as_ref().ok_or("Missing source directory")?;
        let today = Utc::now().date_naive();
        let cutoff = today
            .checked_sub_days(Days::new(RETENTION_DAYS))
            .unwrap_or(today);
        let file_cutoff = if self.provider == Provider::Codex {
            SystemTime::now()
                .checked_sub(self.codex_max_age)
                .map(|time| DateTime::<Utc>::from(time).date_naive().min(cutoff))
                .unwrap_or(cutoff)
        } else {
            cutoff
        };
        let depth = if self.provider == Provider::Claude {
            8
        } else {
            3
        };
        let (paths, mut complete) = files(root, depth)?;
        let mut claude = BTreeMap::<String, Vec<_>>::new();
        let mut codex = BTreeMap::<String, Session>::new();
        let mut anonymous = Vec::new();
        let mut retained = HashSet::new();
        for path in paths {
            let relative = path.strip_prefix(root)?;
            let kind = match self.provider {
                Provider::Claude => claude_file(relative),
                Provider::Codex
                    if path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with("rollout-")) =>
                {
                    None
                }
                _ => continue,
            };
            if self.provider == Provider::Claude && kind.is_none() {
                continue;
            }
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                complete = false;
                continue;
            };
            if !metadata.is_file() || !retained_mtime(metadata.modified().ok(), file_cutoff) {
                continue;
            }
            retained.insert(path.clone());
            let cached = self.cache.entry(path.clone()).or_default();
            let subagent = kind.as_ref().is_some_and(|(_, side)| *side);
            match refresh_file(
                cached,
                &path,
                &metadata,
                self.provider,
                subagent,
                self.share_prompts,
            ) {
                Ok(true) if self.provider == Provider::Claude => {
                    report.claude_files += 1;
                    report.subagent_files += usize::from(subagent);
                }
                Ok(_) => {}
                Err(_) => {
                    complete = false;
                    continue;
                }
            }
            if let Some((parent, _)) = kind {
                report.claude_session_ids.insert(parent.clone());
                report
                    .claude_session_ids
                    .extend(cached.source.claude.session_ids.iter().cloned());
                claude.entry(parent).or_default().push(path);
                continue;
            }
            let mut session = cached.source.codex.clone();
            session.modified = cached.modified;
            if let Some(id) = &session.id {
                report.codex_session_ids.insert(id.clone());
                let entry = codex.entry(id.clone()).or_default();
                if session.modified >= entry.modified {
                    *entry = session;
                }
            } else {
                anonymous.push(session);
            }
        }
        self.cache.retain(|path, _| retained.contains(path));
        if self.provider == Provider::Claude {
            let days = claude_daily(
                claude
                    .values()
                    .flatten()
                    .map(|path| &self.cache[path].source.claude),
                cutoff,
                today,
            );
            if complete {
                report.daily.insert(Provider::Claude, days);
            }
            report
                .sessions
                .extend(claude.into_iter().map(|(id, paths)| {
                    let files = paths
                        .iter()
                        .map(|path| &self.cache[path].source.claude)
                        .collect::<Vec<_>>();
                    claude_session(id, &files)
                }));
        } else {
            let daily = report.daily.entry(self.provider).or_default();
            for mut session in codex.into_values().chain(anonymous) {
                for (day, tokens) in std::mem::take(&mut session.daily) {
                    if day >= cutoff && day <= today {
                        let total = daily.entry(day).or_default();
                        *total = total.saturating_add(tokens);
                    }
                }
                report.sessions.push(session);
            }
        }
        if complete {
            report.complete_daily.push(self.provider);
        }
        Ok(())
    }
}

fn claude_file(relative: &Path) -> Option<(String, bool)> {
    let parts: Vec<_> = relative.iter().collect();
    match parts.as_slice() {
        [_, file] => Some((Path::new(file).file_stem()?.to_str()?.into(), false)),
        [_, parent, subagents, .., _] if *subagents == "subagents" => {
            Some((parent.to_str()?.into(), true))
        }
        _ => None,
    }
}

fn retained_mtime(modified: Option<SystemTime>, cutoff: chrono::NaiveDate) -> bool {
    modified.is_none_or(|modified| DateTime::<Utc>::from(modified).date_naive() >= cutoff)
}

fn file_identity(metadata: &fs::Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}

fn refresh_file(
    cached: &mut LogFile,
    path: &Path,
    metadata: &fs::Metadata,
    provider: Provider,
    subagent: bool,
    share_prompts: bool,
) -> std::io::Result<bool> {
    let modified = metadata.modified().ok();
    let length = metadata.len();
    let identity = file_identity(metadata);
    if cached.identity == identity
        && cached.length == length
        && modified.is_some()
        && cached.modified == modified
    {
        return Ok(false);
    }
    let mut file = File::open(path)?;
    if cached.identity != identity || length <= cached.length {
        *cached = LogFile::default();
    }
    file.seek(SeekFrom::Start(cached.cursor.offset))?;
    // Limit this pass to the sampled length so bytes appended during a read are handled next time.
    let remaining = length.saturating_sub(cached.cursor.offset);
    read_lines(
        BufReader::new(file.take(remaining)),
        &mut cached.cursor,
        |line| match provider {
            Provider::Claude => cached.source.claude.read(line, share_prompts, subagent),
            Provider::Codex => codex_line(&mut cached.source.codex, line, share_prompts),
            Provider::Openbot | Provider::Other => {}
        },
    )?;
    cached.modified = modified;
    cached.identity = identity;
    cached.length = length;
    Ok(true)
}

fn estimate(session: &Session, prices: &BTreeMap<String, Price>) -> Option<f64> {
    if session.model_usage.is_empty() {
        return session.usage?.cost(*prices.get(session.model.as_ref()?)?);
    }
    let total = session
        .model_usage
        .iter()
        .try_fold(0., |total, (model, usage)| {
            Some(total + usage.cost(*prices.get(model)?)?)
        })?;
    total.is_finite().then_some(total)
}

impl Pane {
    fn key(&self) -> String {
        let encoded = serde_json::json!([self.workspace_id, self.pane_id]).to_string();
        stable_id(encoded.as_bytes())
    }
}

fn project_name(cwd: &Path, home: Option<&Path>) -> Option<String> {
    let resolved = fs::canonicalize(cwd).unwrap_or_else(|_| normalize(cwd));
    {
        let home = home?;
        let resolved_home = fs::canonicalize(home).unwrap_or_else(|_| normalize(home));
        if home.starts_with(normalize(cwd)) || resolved_home.starts_with(&resolved) {
            return None;
        }
    }
    normalize(cwd)
        .file_name()?
        .to_str()
        .map(|name| clean(name, MAX_LABEL))
}

fn normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir if result.has_root() || result.file_name().is_some() => {
                result.pop();
            }
            Component::CurDir => {}
            part => result.push(part),
        }
    }
    result
}

struct DisplayOptions<'a> {
    home: Option<&'a Path>,
    names: bool,
    titles: bool,
    claude_window: Option<u64>,
    prices: &'a BTreeMap<String, Price>,
}

fn matches(
    panes: &[Pane],
    sessions: &[Session],
    now: SystemTime,
    recency: Duration,
) -> Vec<Option<usize>> {
    let earliest = now.checked_sub(recency);
    let recent = |session: &Session| {
        session.modified.is_some_and(|modified| {
            modified <= now && earliest.is_none_or(|earliest| modified >= earliest)
        })
    };
    let after_birth = |pane: &Pane, session: &Session| {
        pane.not_before
            .is_none_or(|floor| session.started.is_some_and(|started| started >= floor))
    };
    let mut matches = vec![None; panes.len()];
    let mut claimed = HashSet::new();
    let mut ordered: Vec<_> = (0..panes.len()).collect();
    ordered.sort_by_cached_key(|&index| {
        (
            panes[index].pane_id.to_string(),
            panes[index].workspace_id.to_string(),
        )
    });
    for &index in &ordered {
        let pane = &panes[index];
        let Some(id) = &pane.agent_session else {
            continue;
        };
        matches[index] = sessions
            .iter()
            .enumerate()
            .position(|(candidate, session)| {
                session.id.as_deref() == Some(id.value.as_str())
                    && match pane.agent {
                        Provider::Claude => session.provider == Some(Provider::Claude),
                        Provider::Codex => {
                            session.provider == Some(Provider::Codex)
                                && recent(session)
                                && after_birth(pane, session)
                                && claimed.insert(candidate)
                        }
                        Provider::Openbot | Provider::Other => false,
                    }
            });
    }
    for index in ordered {
        let pane = &panes[index];
        if pane.agent != Provider::Codex || pane.agent_session.is_some() {
            continue;
        }
        matches[index] = sessions
            .iter()
            .enumerate()
            .filter(|(candidate, session)| {
                !claimed.contains(candidate)
                    && session.cwd.as_ref() == Some(&pane.cwd)
                    && recent(session)
                    && after_birth(pane, session)
            })
            .max_by_key(|(_, session)| session.modified)
            .map(|(candidate, _)| {
                claimed.insert(candidate);
                candidate
            });
    }
    matches
}

fn display_name(
    name: Option<&str>,
    cwd: &Path,
    project: Option<&str>,
    kind: &str,
    short_id: &str,
    options: &DisplayOptions<'_>,
) -> String {
    let home_basename = options
        .home
        .and_then(Path::file_name)
        .and_then(|part| part.to_str());
    let cwd_basename = cwd.file_name().and_then(|part| part.to_str());
    name.filter(|name| {
        options.home.is_some()
            && options.names
            && !name.trim().is_empty()
            && !name.contains(['/', '\\'])
    })
    .filter(|name| {
        project.is_some() || (Some(*name) != home_basename && Some(*name) != cwd_basename)
    })
    .map(|name| clean(name, MAX_LABEL))
    .unwrap_or_else(|| format!("{kind} {short_id}"))
}

fn stable_id(bytes: &[u8]) -> String {
    // FNV-1a keeps identifiers stable across Rust and process versions.
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    });
    format!("{hash:016x}")
}

fn join(pane: &Pane, session: Option<&Session>, options: &DisplayOptions<'_>) -> Agent {
    let usage = session.and_then(|s| s.usage);
    let project = project_name(&pane.cwd, options.home);
    let id = pane.occupant_id.clone().unwrap_or_else(|| pane.key());
    let kind = match pane.agent {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
        Provider::Openbot | Provider::Other => "OpenBot",
    };
    let name = display_name(
        pane.name.as_deref(),
        &pane.cwd,
        project.as_deref(),
        kind,
        &id[..8],
        options,
    );
    Agent {
        id,
        name,
        origin: pane.agent,
        status: pane.agent_status,
        project,
        doing: options
            .titles
            .then(|| {
                pane.terminal_title_stripped
                    .as_deref()
                    .map(short)
                    .filter(|s| !s.is_empty())
                    .or_else(|| session.and_then(|s| s.title.clone()))
            })
            .flatten(),
        prompt: session.and_then(|s| s.prompt.clone()),
        model: session.and_then(|s| s.model.as_deref().map(|model| clean(model, MAX_LABEL))),
        context: session.and_then(|s| s.context),
        window: session.and_then(|s| {
            s.window.or_else(|| {
                (pane.agent == Provider::Claude)
                    .then_some(options.claude_window)
                    .flatten()
            })
        }),
        output: usage.map(|u| u.output_tokens),
        cache_read: usage.map(|u| u.cache_read_input_tokens),
        turns: session.and_then(|s| s.turns),
        cost: session.and_then(|s| estimate(s, options.prices)),
    }
}

fn machine_alias(value: Option<String>, dry_run: bool) -> Result<String> {
    let machine = value.unwrap_or_else(|| "local".into());
    if !dry_run && machine == "local" {
        return Err("Set BOT_DECK_MACHINE to a unique alias other than local; hosts sharing an alias overwrite discovery and can undercount daily totals".into());
    }
    if machine.is_empty()
        || machine.len() > 80
        || !machine
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err(
            "BOT_DECK_MACHINE must be a short label using letters, digits, hyphens or underscores"
                .into(),
        );
    }
    Ok(machine)
}

fn current_rates(sessions: &[Session], now: DateTime<Utc>) -> Vec<Rate> {
    let mut by_window = BTreeMap::new();
    for session in sessions {
        for rate in &session.rates {
            let current = rate.resets_at.is_some()
                || session
                    .rate_at
                    .is_some_and(|at| rate.within_window(at.timestamp(), now.timestamp()));
            if current && rate.is_valid_at(now.timestamp()) {
                let ranked = ((session.rate_at, session.modified), rate);
                let entry = by_window.entry(rate.window_minutes).or_insert(ranked);
                if ranked.0 > entry.0 {
                    *entry = ranked;
                }
            }
        }
    }
    by_window
        .into_values()
        .map(|(_, rate)| rate.clone())
        .collect()
}

fn select_daily(
    mut daily: Daily,
    complete: &[Provider],
    today: chrono::NaiveDate,
    recount_days: Option<u64>,
) -> (Daily, Vec<Provider>) {
    let Some(cutoff) = recount_days.and_then(|days| recount_cutoff(today, days)) else {
        return (daily, Vec::new());
    };
    daily.retain(|provider, days| {
        days.retain(|day, tokens| *day >= cutoff && *day <= today && *tokens > 0);
        complete.contains(provider) && !days.is_empty()
    });
    let providers = daily.keys().copied().collect();
    (daily, providers)
}

pub fn run(once: bool, dry_run: bool, recount_days: Option<u64>) -> Result<()> {
    let once = once || recount_days.is_some();
    let machine = machine_alias(config::get("MACHINE"), dry_run)?;
    let interval = Duration::from_secs(config::number("INTERVAL_SECS", 5)?.max(1));
    let names = config::flag("SHARE_NAMES", false);
    let titles = config::flag("SHARE_TITLES", false);
    let window = config::number("CLAUDE_CONTEXT_WINDOW", 0)?;
    let recency = Duration::from_secs(config::number(
        "CODEX_MATCH_MAX_AGE_SECS",
        RETENTION_DAYS * 86400,
    )?);
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let share_prompts = config::flag("SHARE_PROMPTS", false);
    let prices = config::get("PRICES_JSON")
        .map(|s| serde_json::from_str(&s))
        .transpose()
        .map_err(|_| "Invalid BOT_DECK_PRICES_JSON")?
        .unwrap_or_default();
    let options = DisplayOptions {
        home: home.as_deref(),
        names,
        titles,
        claude_window: (window > 0).then_some(window),
        prices: &prices,
    };
    let mut sources: Vec<Box<dyn Source + '_>> = Vec::new();
    if config::flag("ENABLE_HERDR", true) {
        let state_path = config::state_dir().map(|dir| dir.join("panes.json"));
        let history = state_path
            .as_deref()
            .map(PaneHistory::load)
            .transpose()
            .unwrap_or_else(|_| {
                eprintln!("bot-deck: could not load collector pane history");
                None
            })
            .unwrap_or_default();
        sources.push(Box::new(Herdr {
            history,
            state_path,
            save_failed: false,
        }));
    }
    if config::flag("ENABLE_CLAUDE", true) {
        sources.push(Box::new(Logs {
            root: config::path("CLAUDE_DIR", ".claude/projects"),
            provider: Provider::Claude,
            share_prompts,
            codex_max_age: recency,
            cache: BTreeMap::new(),
        }));
    }
    if config::flag("ENABLE_CODEX", true) {
        sources.push(Box::new(Logs {
            root: config::path("CODEX_DIR", ".codex/sessions"),
            provider: Provider::Codex,
            share_prompts,
            codex_max_age: recency,
            cache: BTreeMap::new(),
        }));
    }

    if config::flag("ENABLE_CLAUDE_LIMITS", true)
        && let Some(directory) = config::state_dir()
    {
        sources.push(Box::new(ClaudeLimits {
            path: directory.join(statusline::CACHE_FILE),
        }));
    }

    if config::flag("ENABLE_OPENBOT", true)
        && let Some(database) = config::get("OPENBOT_DB").map(PathBuf::from).or_else(|| {
            home.as_deref()
                .map(|home| home.join("Library/Application Support/OpenBot/openbot.db"))
        })
    {
        sources.push(Box::new(openbot::OpenBot::new(
            database,
            config::get("SQLITE_BIN").unwrap_or_else(|| "sqlite3".into()),
            Duration::from_secs(config::number("OPENBOT_ACTIVE_SECS", 90)?),
            &options,
        )));
    }

    let destination = if dry_run {
        None
    } else {
        let raw = config::get("SERVER_URL").ok_or("Set BOT_DECK_SERVER_URL")?;
        let mut url = url::Url::parse(&raw).map_err(|_| "Invalid BOT_DECK_SERVER_URL")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("BOT_DECK_SERVER_URL must be an HTTP(S) base URL without credentials, query or fragment".into());
        }
        url.set_path(&format!("{}/api/ingest", url.path().trim_end_matches('/')));
        Some((url, config::token()?))
    };
    let client: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let stale = Duration::from_secs(config::number("STALE_SECS", 20)?);
    let (mut herdr_carry, mut openbot_carry) = (Carry::default(), Carry::default());
    let mut truncating = false;
    loop {
        let mut report = Report::default();
        for source in &mut sources {
            if source.read(&mut report).is_err() {
                eprintln!("bot-deck: {} source unavailable", source.name());
            }
        }
        let mut joined_count = 0;
        let herdr_cards: Option<Vec<Agent>> = report.panes.map(|panes| {
            let joined = matches(&panes, &report.sessions, SystemTime::now(), recency);
            joined_count = joined.iter().flatten().count();
            panes
                .iter()
                .zip(joined)
                .map(|(pane, matched)| {
                    join(pane, matched.map(|index| &report.sessions[index]), &options)
                })
                .collect()
        });
        // A failed discovery source keeps its last cards for the stale window, so the other
        // source's success does not clear them.
        let tick = Instant::now();
        let herdr_cards = herdr_carry.resolve(herdr_cards, tick, stale);
        let openbot_cards = openbot_carry.resolve(report.openbot_agents, tick, stale);
        let mut agents = match (herdr_cards, openbot_cards) {
            (None, None) => None,
            (first, second) => Some(first.into_iter().chain(second).flatten().collect()),
        };
        if let Some(agents) = &mut agents {
            let capped = cap_agents(agents);
            if capped && !truncating {
                eprintln!(
                    "bot-deck: more than {MAX_AGENTS} agents; sending working and blocked first"
                );
            }
            truncating = capped;
        }
        let now = Utc::now();
        let (daily, full_recount) = select_daily(
            report.daily,
            &report.complete_daily,
            now.date_naive(),
            recount_days,
        );
        let provider_days: usize = daily.values().map(BTreeMap::len).sum();
        let snapshot = Snapshot {
            machine: machine.clone(),
            agents,
            daily,
            recount_days: recount_days.filter(|_| !full_recount.is_empty()),
            full_recount,
            rates: report
                .claude_rates
                .into_iter()
                .chain(current_rates(&report.sessions, now))
                .collect(),
        };
        if dry_run {
            eprintln!(
                "bot-deck: agents_joined={joined_count} claude_files_read={} claude_subagent_files_read={}",
                report.claude_files, report.subagent_files
            );
        }
        let body = serde_json::to_string(&snapshot)?;
        if let Some((url, token)) = &destination {
            let result = client
                .post(url.as_str())
                .header("Authorization", format!("Bearer {token}"))
                .header("Content-Type", "application/json")
                .send(body.as_bytes())
                .ok()
                .filter(|response| response.status().is_success());
            if result.is_none() {
                if once {
                    return Err("Snapshot delivery failed".into());
                }
                eprintln!("bot-deck: snapshot delivery failed");
            } else if recount_days.is_some() {
                eprintln!("bot-deck: recount sent {provider_days} provider-days");
            }
        } else {
            println!("{body}");
            if recount_days.is_some() {
                eprintln!("bot-deck: recount would send {provider_days} provider-days (dry run)");
            }
        }
        if once {
            return Ok(());
        }
        thread::sleep(interval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERDR: &str = r#"{"result":{"snapshot":{"agents":[{"agent":"claude","pane_id":1,"workspace_id":"w","agent_status":"blocked","cwd":"/example/sample-app","agent_session":{"value":"c"}},{"agent":"codex","pane_id":2,"workspace_id":"w","cwd":"/example/sample-app"},{"agent":"unknown"}],"workspaces":[{"workspace_id":"w","label":"Sample"}]}}}"#;
    const CLAUDE: &str = r#"invalid
{"type":"assistant","sessionId":"c","timestamp":"2026-01-01T12:00:00Z","message":{"id":"m","model":"fictional","usage":{"input_tokens":5,"cache_read_input_tokens":2,"cache_creation_input_tokens":3,"output_tokens":7}}}
{"type":"assistant","sessionId":"c","timestamp":"2026-01-01T12:00:00Z","message":{"id":"m","usage":{"input_tokens":5,"output_tokens":7}}}
{"type":"last-prompt","sessionId":"c","lastPrompt":"Write a synthetic test"}
{"type":"ai-title","sessionId":"c","aiTitle":"Example"}
"#;
    const CODEX: &str = r#"{"type":"session_meta","payload":{"id":"x","cwd":"/example/sample-app"}}
{"type":"event_msg","timestamp":"2026-01-01T23:59:00Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"cached_input_tokens":3,"output_tokens":2,"total_tokens":12}}}}
{"type":"event_msg","timestamp":"2026-01-02T00:01:00Z","payload":{"type":"token_count","info":{"model_context_window":100,"last_token_usage":{"input_tokens":13},"total_token_usage":{"input_tokens":23,"cached_input_tokens":5,"output_tokens":3,"total_tokens":26}},"rate_limits":{"primary":{"used_percent":38,"window_minutes":300,"resets_at":1900000000}}}}
{"type":"event_msg","timestamp":"2026-01-02T00:02:00Z","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":26}}}}
"#;

    fn parse_claude(reader: impl BufRead, share_prompts: bool) -> Session {
        let mut file = ClaudeRecords::default();
        read_lines(reader, &mut Cursor::default(), |line| {
            file.read(line, share_prompts, false)
        })
        .unwrap();
        let mut session = claude_session("c".into(), &[&file]);
        session.daily = claude_daily(
            [&file].into_iter(),
            chrono::NaiveDate::MIN,
            chrono::NaiveDate::MAX,
        );
        session
    }

    fn parse_codex(reader: impl BufRead, share_prompts: bool) -> Session {
        let mut session = Session::default();
        read_lines(reader, &mut Cursor::default(), |line| {
            codex_line(&mut session, line, share_prompts)
        })
        .unwrap();
        session
    }

    fn options(prices: &BTreeMap<String, Price>) -> DisplayOptions<'_> {
        DisplayOptions {
            home: Some(Path::new("/example/generic-home")),
            names: false,
            titles: false,
            claude_window: None,
            prices,
        }
    }

    fn card(id: &str, status: Status) -> Agent {
        Agent {
            id: id.into(),
            name: id.into(),
            origin: Provider::Openbot,
            status,
            project: None,
            doing: None,
            prompt: None,
            model: None,
            context: None,
            window: None,
            output: None,
            cache_read: None,
            turns: None,
            cost: None,
        }
    }

    #[test]
    fn combined_agents_are_capped_keeping_working_and_blocked_first() {
        let mut agents: Vec<Agent> = (0..MAX_AGENTS)
            .map(|index| card(&format!("idle-{index}"), Status::Idle))
            .collect();
        agents.push(card("late-working", Status::Working));
        agents.push(card("late-blocked", Status::Blocked));
        assert!(cap_agents(&mut agents));
        assert_eq!(agents.len(), MAX_AGENTS);
        assert!(agents.iter().any(|agent| agent.id == "late-working"));
        assert!(agents.iter().any(|agent| agent.id == "late-blocked"));
        assert!(!cap_agents(&mut agents));
    }

    #[test]
    fn failed_source_keeps_last_cards_only_for_the_stale_window() {
        let window = Duration::from_secs(20);
        let start = Instant::now();
        let mut carry = Carry::default();
        assert!(carry.resolve(None, start, window).is_none());
        let fresh = carry.resolve(Some(vec![card("kept", Status::Idle)]), start, window);
        assert_eq!(fresh.unwrap().len(), 1);
        let during = carry.resolve(None, start + Duration::from_secs(19), window);
        assert_eq!(during.unwrap()[0].id, "kept");
        assert!(
            carry
                .resolve(None, start + Duration::from_secs(20), window)
                .is_none()
        );
        assert!(
            carry
                .resolve(None, start + Duration::from_secs(21), window)
                .is_none()
        );
        // An empty successful result is authoritative and clears cards immediately.
        carry.resolve(Some(vec![card("kept", Status::Idle)]), start, window);
        assert!(
            carry
                .resolve(Some(Vec::new()), start, window)
                .unwrap()
                .is_empty()
        );
        assert!(carry.resolve(None, start, window).unwrap().is_empty());
    }

    #[test]
    fn herdr_validates_entries_and_defaults_missing_optional_fields() {
        let panes = parse_herdr(HERDR.as_bytes()).unwrap();
        assert_eq!(panes.len(), 2);
        assert_eq!(panes[0].agent_status, Status::Blocked);
        assert_eq!(panes[1].agent_status, Status::Unknown);
        assert!(panes[1].name.is_none());
        assert!(panes[1].terminal_title_stripped.is_none());
        assert!(panes[1].agent_session.is_none());
        assert!(parse_herdr(br#"{"result":{"snapshot":{}}}"#).is_err());
    }

    #[test]
    fn herdr_maps_explicit_statuses_and_unknown_strings() {
        for (input, expected) in [
            ("working", Status::Working),
            ("idle", Status::Idle),
            ("done", Status::Done),
            ("blocked", Status::Blocked),
            ("unknown", Status::Unknown),
            ("future-state", Status::Unknown),
        ] {
            let snapshot = HERDR.replace("blocked", input);
            assert_eq!(
                parse_herdr(snapshot.as_bytes()).unwrap()[0].agent_status,
                expected
            );
        }
    }

    #[test]
    fn claude_sums_usage_and_skips_invalid_lines_and_duplicate_messages() {
        let session = parse_claude(CLAUDE.as_bytes(), false);
        let usage = session.usage.unwrap();
        assert_eq!(
            (
                usage.input_tokens,
                usage.cache_read_input_tokens,
                usage.cache_creation_input_tokens,
                usage.output_tokens
            ),
            (5, 2, 3, 7)
        );
        assert_eq!(session.turns, Some(1));
        assert_eq!(session.daily.values().copied().collect::<Vec<_>>(), [17]);
    }

    #[test]
    fn claude_uses_latest_assistant_timestamp_for_context_and_model() {
        let input = r#"{"type":"assistant","timestamp":"2026-01-02T00:00:00Z","message":{"model":"latest","usage":{"input_tokens":10,"cache_read_input_tokens":20,"cache_creation_input_tokens":30,"output_tokens":1}}}
not json
{"type":"assistant","timestamp":"2026-01-01T23:59:59Z","message":{"model":"older","usage":{"input_tokens":4,"output_tokens":2}}}
"#;
        let session = parse_claude(input.as_bytes(), false);
        assert_eq!(session.context, Some(60));
        assert_eq!(session.model.as_deref(), Some("latest"));
        assert_eq!(session.usage.unwrap().output_tokens, 3);
    }

    #[test]
    fn claude_last_prompt_requires_opt_in() {
        assert!(parse_claude(CLAUDE.as_bytes(), false).prompt.is_none());
        assert_eq!(
            parse_claude(CLAUDE.as_bytes(), true).prompt.as_deref(),
            Some("Write a synthetic test")
        );
    }

    #[test]
    fn codex_cumulative_usage_crosses_midnight_without_counting_cache_twice() {
        let session = parse_codex(CODEX.as_bytes(), false);
        assert_eq!(
            session.daily.values().copied().collect::<Vec<_>>(),
            [12, 14]
        );
        let usage = session.usage.unwrap();
        assert_eq!(
            (
                usage.input_tokens,
                usage.cache_read_input_tokens,
                usage.output_tokens,
                usage.total_tokens
            ),
            (18, 5, 3, 26)
        );
    }

    #[test]
    fn codex_rates_survive_missing_usage_and_carry_both_durations() {
        let input = r#"{"type":"session_meta","payload":{"session_id":"x"}}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"output_tokens":null}},"rate_limits":{"primary":{"used_percent":38,"window_minutes":300,"resets_at":1900000000},"secondary":{"used_percent":12,"window_minutes":10080}}}}
{"type":"event_msg","payload":{"type":"token_count"}}
"#;
        let session = parse_codex(input.as_bytes(), false);
        assert_eq!(session.id.as_deref(), Some("x"));
        assert!(session.usage.is_none());
        assert!(session.window.is_none());
        assert!(session.context.is_none());
        let [primary, secondary] = session.rates.as_slice() else {
            panic!("missing rate windows")
        };
        assert_eq!(
            (
                primary.window_minutes,
                primary.used_percent,
                primary.resets_at
            ),
            (300, 38., Some(1_900_000_000))
        );
        assert_eq!(
            (
                secondary.window_minutes,
                secondary.used_percent,
                secondary.resets_at
            ),
            (10080, 12., None)
        );
    }

    #[test]
    fn joins_claude_by_id_and_applies_only_a_configured_window() {
        let wrong = Session {
            id: Some("different-session".into()),
            context: Some(999),
            ..Session::default()
        };
        let sessions = [wrong, parse_claude(CLAUDE.as_bytes(), false)];
        let panes = parse_herdr(HERDR.as_bytes()).unwrap();
        let found = matches(&panes, &sessions, SystemTime::now(), Duration::ZERO);
        assert_eq!(found, [Some(1), None]);
        let prices = BTreeMap::new();
        let mut settings = options(&prices);
        let agent = join(&panes[0], Some(&sessions[1]), &settings);
        assert_eq!((agent.context, agent.window), (Some(10), None));
        settings.claude_window = Some(100);
        assert_eq!(
            join(&panes[0], Some(&sessions[1]), &settings).window,
            Some(100)
        );
        assert_eq!(join(&panes[0], None, &settings).window, None);
    }

    #[test]
    fn codex_reserves_exact_ids_before_recent_exclusive_directory_matching() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let recency = Duration::from_secs(30);
        let mut session = parse_codex(CODEX.as_bytes(), false);
        session.modified = Some(now);
        let recent = Session {
            id: Some("fallback".into()),
            modified: Some(now - Duration::from_secs(1)),
            ..session.clone()
        };
        let old = Session {
            id: Some("old".into()),
            modified: Some(now - Duration::from_secs(31)),
            ..session.clone()
        };
        session.cwd = None; // Exact IDs can match even when rollout metadata omits cwd.
        let mut panes = parse_herdr(HERDR.as_bytes()).unwrap();
        panes.remove(0);
        let more = parse_herdr(HERDR.as_bytes()).unwrap().remove(1);
        panes.push(more);
        panes[1].pane_id = Value::from(3);
        panes[1].agent_session = Some(SessionRef { value: "x".into() });
        panes[1].cwd = "/example/different-project".into();
        let mut unmatched = parse_herdr(HERDR.as_bytes()).unwrap().remove(1);
        unmatched.pane_id = Value::from(4);
        panes.push(unmatched);
        let found = matches(&panes, &[old, recent, session], now, recency);
        assert_eq!(found[1], Some(2));
        assert_eq!(found.iter().filter(|&&index| index == Some(1)).count(), 1);
        assert_eq!(found.iter().filter(|index| index.is_none()).count(), 1);
        assert!(!found.contains(&Some(0)));
        let prices = BTreeMap::new();
        let card = join(
            &panes[found.iter().position(Option::is_none).unwrap()],
            None,
            &options(&prices),
        );
        assert!(card.context.is_none() && card.output.is_none());

        let session = Session {
            cwd: Some(panes[0].cwd.clone()),
            modified: Some(now),
            started: Some(now - Duration::from_secs(31)),
            ..Session::default()
        };
        assert_eq!(matches(&panes[..1], &[session], now, recency), [Some(0)]);
    }

    #[test]
    fn default_snapshot_hides_home_ancestors_and_uses_neutral_labels() {
        let home = Path::new("/example/private-parent/private-account");
        let prices = BTreeMap::new();
        let mut settings = options(&prices);
        settings.home = Some(home);
        let mut pane = parse_herdr(HERDR.as_bytes()).unwrap().remove(0);
        let mut agents = Vec::new();
        for path in [
            home,
            home.parent().unwrap(),
            Path::new("/"),
            &home.join("work/.."),
        ] {
            pane.cwd = path.into();
            pane.name = None;
            let agent = join(&pane, None, &settings);
            assert_eq!(agent.project, None);
            assert!(agent.name.starts_with("Claude "));
            agents.push(agent);
        }
        pane.cwd = home.join("sample-app");
        pane.name = Some("Review pane".into());
        settings.names = true;
        assert_eq!(join(&pane, None, &settings).name, "Review pane");
        settings.names = false;
        let agent = join(&pane, None, &settings);
        assert!(agent.name.starts_with("Claude "));
        assert_eq!(agent.project.as_deref(), Some("sample-app"));
        agents.push(agent);
        let snapshot = Snapshot {
            machine: "dev-node".into(),
            agents: Some(agents),
            daily: Daily::new(),
            full_recount: Vec::new(),
            recount_days: None,
            rates: Vec::new(),
        };
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(
            !json.contains("private-account")
                && !json.contains("private-parent")
                && !json.contains('/')
        );
        assert_eq!(pane.key(), "67af3b4905335b31");
    }

    #[test]
    fn sending_requires_explicit_alias_but_dry_run_can_use_local() {
        assert!(machine_alias(None, false).is_err());
        assert!(machine_alias(Some("local".into()), false).is_err());
        assert_eq!(machine_alias(None, true).unwrap(), "local");
        assert_eq!(
            machine_alias(Some("dev-node".into()), false).unwrap(),
            "dev-node"
        );
    }

    #[test]
    fn stale_rate_observations_without_resets_expire_by_window() {
        let at = "2026-01-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let rates = vec![
            Rate {
                provider: crate::model::RateProvider::Codex,
                used_percent: 10.,
                window_minutes: 300,
                resets_at: None,
            },
            Rate {
                provider: crate::model::RateProvider::Codex,
                used_percent: 15.,
                window_minutes: 10080,
                resets_at: None,
            },
        ];
        let sessions = [Session {
            rates,
            rate_at: Some(at),
            ..Session::default()
        }];
        assert_eq!(current_rates(&sessions, at).len(), 2);
        assert_eq!(
            current_rates(&sessions, at + chrono::Duration::hours(5)).len(),
            1
        );
        assert!(current_rates(&sessions, at + chrono::Duration::days(7)).is_empty());
    }

    #[test]
    fn claude_subagent_files_merge_by_parent_and_max_output_without_replacing_context() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("claude-fixture-{}", std::process::id()));
        let project = root.join("project");
        let subagents = project.join("parent/subagents/nested");
        fs::create_dir_all(&subagents).unwrap();
        let today = Utc::now().date_naive();
        let line = |id, model, hour, output, side| {
            format!(
                "{{\"type\":\"assistant\",\"timestamp\":\"{today}T{hour}:00:00Z\",\"isSidechain\":{side},\"message\":{{\"id\":\"{id}\",\"model\":\"{model}\",\"usage\":{{\"input_tokens\":10,\"output_tokens\":{output}}}}}}}\n"
            )
        };
        fs::write(
            project.join("parent.jsonl"),
            line("same", "main", "01", 2, false) + &line("inline", "side", "03", 1, true),
        )
        .unwrap();
        fs::write(
            subagents.join("agent-a.jsonl"),
            line("same", "sub", "02", 7, true) + &line("separate", "sub", "04", 3, true),
        )
        .unwrap();
        fs::write(
            subagents.join("agent-b.jsonl"),
            line("same", "sub", "05", 1, true),
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&subagents, project.join("parent/subagents/link")).unwrap();
        let mut source = Logs {
            root: Some(root.clone()),
            provider: Provider::Claude,
            share_prompts: false,
            codex_max_age: Duration::ZERO,
            cache: BTreeMap::new(),
        };
        let mut report = Report::default();
        source.read(&mut report).unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_eq!((report.claude_files, report.subagent_files), (3, 2));
        assert_eq!(report.sessions.len(), 1);
        let session = &report.sessions[0];
        assert_eq!(session.id.as_deref(), Some("parent"));
        assert_eq!(session.model.as_deref(), Some("main"));
        assert_eq!((session.turns, session.context), (Some(3), Some(10)));
        assert_eq!(session.usage.unwrap().output_tokens, 11);
        assert_eq!(report.daily[&Provider::Claude][&today], 41);
    }

    #[test]
    fn parser_bounds_line_memory_and_resumes_at_a_partial_line() {
        let mut input = vec![b'x'; MAX_LINE + 100];
        input.extend_from_slice(b"\n{\"count\":1}\n{\"count\":2");
        let mut values = Vec::new();
        let mut cursor = Cursor::default();
        read_lines(input.as_slice(), &mut cursor, |line| values.push(line)).unwrap();
        assert_eq!(values, [serde_json::json!({"count": 1})]);
        input.extend_from_slice(b"}\n");
        read_lines(&input[cursor.offset as usize..], &mut cursor, |line| {
            values.push(line)
        })
        .unwrap();
        assert_eq!(values[1], serde_json::json!({"count": 2}));
        assert_eq!(cursor.offset, input.len() as u64);
    }

    #[test]
    fn file_cursor_applies_only_new_events_and_resets_after_truncation() {
        use std::io::Write;
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("codex-cursor-{}.jsonl", std::process::id()));
        let event = b"{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\"}}\n";
        fs::write(&path, event).unwrap();
        let mut cache = LogFile::default();
        let refresh = |file: &mut LogFile| {
            refresh_file(
                file,
                &path,
                &fs::metadata(&path).unwrap(),
                Provider::Codex,
                false,
                false,
            )
            .unwrap()
        };
        assert!(refresh(&mut cache));
        assert!(!refresh(&mut cache));
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(event)
            .unwrap();
        assert!(refresh(&mut cache));
        assert_eq!(cache.source.codex.turns, Some(2));
        fs::write(&path, event).unwrap();
        assert!(refresh(&mut cache));
        assert_eq!(cache.source.codex.turns, Some(1));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn retention_excludes_files_before_the_cutoff_day() {
        let time = "2026-02-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        assert!(retained_mtime(Some(time.into()), time.date_naive()));
        assert!(!retained_mtime(
            Some((time - chrono::Duration::seconds(1)).into()),
            time.date_naive()
        ));
    }
    fn codex_panes() -> Vec<Pane> {
        let mut panes = parse_herdr(HERDR.as_bytes()).unwrap();
        panes.remove(0);
        panes
    }

    fn codex_rollout(id: &str, start: SystemTime, modified: SystemTime) -> Session {
        Session {
            provider: Some(Provider::Codex),
            id: Some(id.into()),
            cwd: Some("/example/sample-app".into()),
            started: Some(start),
            modified: Some(modified),
            context: Some(123),
            ..Session::default()
        }
    }

    #[test]
    fn codex_idle_rollout_joins_a_cold_pane_past_fifteen_minutes() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(20_000);
        let old = now - Duration::from_secs(3600);
        let mut panes = codex_panes();
        PaneHistory::default().observe(&mut panes, now);
        let sessions = [codex_rollout("idle", old, old)];
        assert_eq!(
            matches(&panes, &sessions, now, Duration::from_secs(62 * 86400)),
            [Some(0)]
        );
        assert_eq!(
            matches(&panes, &sessions, now, Duration::from_secs(900)),
            [None]
        );
    }

    #[test]
    fn pane_history_survives_restart_and_same_cwd_assignment_is_stable() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("pane-restart-{}", std::process::id()));
        let file = dir.join("panes.json");
        let first = SystemTime::UNIX_EPOCH + Duration::from_secs(20_000);
        let mut panes = codex_panes();
        let mut other = codex_panes().remove(0);
        other.pane_id = Value::from(3);
        panes.push(other);
        let sessions = [
            codex_rollout(
                "newest",
                first - Duration::from_secs(2000),
                first - Duration::from_secs(1800),
            ),
            codex_rollout(
                "older",
                first - Duration::from_secs(4000),
                first - Duration::from_secs(3000),
            ),
        ];
        let age = Duration::from_secs(62 * 86400);
        let mut history = PaneHistory::default();
        history.observe(&mut panes, first);
        let before = matches(&panes, &sessions, first, age);
        assert_eq!(before, [Some(0), Some(1)]);
        history.save(&file).unwrap();
        let mut restarted = PaneHistory::load(&file).unwrap();
        let after = first + Duration::from_secs(3600);
        panes.reverse();
        restarted.observe(&mut panes, after);
        assert!(
            restarted
                .panes
                .values()
                .all(|pane| pane.first_seen == first)
        );
        assert_eq!(matches(&panes, &sessions, after, age), [Some(1), Some(0)]);
        fs::remove_dir_all(dir).unwrap();
    }

    fn observed_pane(
        agent: Provider,
        process: Option<u64>,
        terminal: u64,
        session: Option<&str>,
    ) -> Pane {
        let mut pane = codex_panes().remove(0);
        pane.agent = agent;
        pane.process = process;
        pane.terminal_id = Some(terminal.into());
        pane.agent_session = session.map(|value| SessionRef {
            value: value.into(),
        });
        pane
    }

    fn observe_card(history: &mut PaneHistory, pane: &mut Pane, now: SystemTime) -> Agent {
        history.observe(std::slice::from_mut(pane), now);
        join(pane, None, &options(&BTreeMap::new()))
    }

    fn history_time() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(100 * 86400)
    }

    #[test]
    fn process_info_reads_only_the_foreground_group_and_ignores_the_shell() {
        let info = |group, shell| {
            serde_json::json!({
                "result": {"process_info": {
                    "foreground_process_group_id": group, "shell_pid": shell,
                    "argv": {"arbitrary": ["synthetic secret"]}, "cmdline": 12,
                }}
            })
            .to_string()
        };
        assert_eq!(
            parse_process_info(info(200, 100).as_bytes()).unwrap(),
            Some(200)
        );
        assert_eq!(parse_process_info(info(100, 100).as_bytes()).unwrap(), None);
        assert_eq!(
            parse_process_info(br#"{"result":{"process_info":{"shell_pid":100}}}"#).unwrap(),
            None
        );
        assert!(parse_process_info(br#"{"error":"unavailable"}"#).is_err());
    }

    #[test]
    fn a_failed_process_query_leaves_the_remaining_panes_unknown() {
        let mut panes = (1..=4)
            .map(|id| {
                let mut pane = observed_pane(Provider::Codex, None, 1, None);
                pane.pane_id = id.into();
                pane
            })
            .collect::<Vec<_>>();
        let mut requested = Vec::new();
        read_pane_processes(&mut panes, |id| {
            let id = id.as_u64().unwrap();
            requested.push(id);
            match id {
                1 => Ok(None),
                2 => Ok(Some(200)),
                _ => Err("synthetic query failure".into()),
            }
        });
        assert_eq!(requested, [1, 2, 3]);
        assert_eq!(
            panes.iter().map(|pane| pane.process).collect::<Vec<_>>(),
            [None, Some(200), None, None]
        );
    }

    #[test]
    fn legacy_history_keeps_the_pane_hash_only_for_panes_seen_on_the_first_snapshot() {
        let reference = observed_pane(Provider::Codex, Some(100), 1, Some("old-session"));
        let legacy_id = reference.key();
        let mut absent = observed_pane(Provider::Claude, Some(200), 1, None);
        absent.pane_id = 9.into();
        let absent_key = absent.key();
        let now = history_time();
        let legacy = serde_json::json!({
            "last_poll": now,
            "panes": {
                &legacy_id: {"first_seen": now, "not_before": null},
                &absent_key: {"first_seen": now, "not_before": null},
            }
        });
        let mut history: PaneHistory = serde_json::from_value(legacy).unwrap();
        let mut present = reference;
        let card = observe_card(&mut history, &mut present, now);
        assert_eq!(card.id, legacy_id);
        assert_eq!(history.panes[&legacy_id].process, Some(100));
        assert_ne!(
            observe_card(&mut history, &mut absent, now + Duration::from_secs(1)).id,
            absent_key
        );
    }

    #[test]
    fn a_process_swap_changes_the_id_even_when_herdr_still_reports_the_previous_session() {
        for (old_agent, new_agent) in [
            (Provider::Claude, Provider::Claude),
            (Provider::Codex, Provider::Codex),
            (Provider::Claude, Provider::Codex),
        ] {
            for next_session in ["old-session", "new-session"] {
                let mut history = PaneHistory::default();
                let now = history_time();
                let first = observe_card(
                    &mut history,
                    &mut observed_pane(old_agent, Some(100), 1, Some("old-session")),
                    now,
                );
                let mut next = observed_pane(new_agent, Some(200), 1, Some(next_session));
                let second = observe_card(&mut history, &mut next, now + Duration::from_secs(1));
                assert_ne!(first.id, second.id);
                assert_eq!(second.origin, new_agent);
                assert!(second.name.ends_with(&second.id[..8]));
                assert_eq!(next.not_before, Some(now));
                if new_agent == Provider::Codex {
                    let sessions = [codex_rollout(
                        next_session,
                        now - Duration::from_secs(1),
                        now,
                    )];
                    assert_eq!(
                        matches(&[next], &sessions, now, Duration::from_secs(10)),
                        [None]
                    );
                }
            }
        }
    }

    #[test]
    fn clearing_the_session_keeps_the_process_id_and_updates_the_session_hash() {
        let mut history = PaneHistory::default();
        let now = history_time();
        let mut pane = observed_pane(Provider::Claude, Some(100), 1, Some("previous-session"));
        let first = observe_card(&mut history, &mut pane, now);
        pane.agent_session = Some(SessionRef {
            value: "cleared-session".into(),
        });
        let card = observe_card(&mut history, &mut pane, now + Duration::from_secs(1));
        assert_eq!(card.id, first.id);
        assert_eq!(
            history.panes[&pane.key()].session.as_deref(),
            Some(stable_id(b"cleared-session").as_str())
        );
        assert!(
            !serde_json::to_string(&history)
                .unwrap()
                .contains("cleared-session")
        );
    }

    #[test]
    fn persisted_ids_survive_collector_restart_for_the_first_and_second_occupants() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("pane-occupant-{}", std::process::id()));
        let file = dir.join("panes.json");
        let now = history_time();
        let mut history = PaneHistory::default();
        let mut previous = None;
        for process in [100, 200] {
            let mut pane =
                observed_pane(Provider::Claude, Some(process), 1, Some("recorded-session"));
            let card = observe_card(&mut history, &mut pane, now);
            assert_ne!(previous.as_deref(), Some(card.id.as_str()));
            history.save(&file).unwrap();
            history = PaneHistory::load(&file).unwrap();
            let mut pane =
                observed_pane(Provider::Claude, Some(process), 1, Some("recorded-session"));
            assert_eq!(observe_card(&mut history, &mut pane, now).id, card.id);
            previous = Some(card.id);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_herdr_restart_reuses_a_known_session_and_waits_up_to_thirty_seconds_for_one() {
        let now = history_time();
        for (new_session, elapsed, keep) in [
            (Some("original"), 0, true),
            (Some("different"), 0, false),
            (Some("original"), 29, true),
            (None, 30, false),
            (Some("original"), 30, false),
        ] {
            let mut history = PaneHistory::default();
            let mut pane = observed_pane(Provider::Claude, Some(100), 1, Some("original"));
            let first = observe_card(&mut history, &mut pane, now);
            let restarted = now + Duration::from_secs(5);
            if elapsed > 0 {
                let mut waiting = observed_pane(Provider::Claude, Some(200), 2, None);
                assert_eq!(
                    observe_card(&mut history, &mut waiting, restarted).id,
                    first.id
                );
                if elapsed == 30 {
                    assert_eq!(
                        observe_card(
                            &mut history,
                            &mut waiting,
                            restarted + Duration::from_secs(29)
                        )
                        .id,
                        first.id
                    );
                }
            }
            let mut pane = observed_pane(Provider::Claude, Some(200), 2, new_session);
            let observed = observe_card(
                &mut history,
                &mut pane,
                restarted + Duration::from_secs(elapsed),
            );
            assert_eq!(observed.id == first.id, keep);
            assert_eq!(history.panes[&pane.key()].process, Some(200));
            assert!(history.panes[&pane.key()].waiting_since.is_none());
        }
    }

    #[test]
    fn unknown_process_keeps_the_occupant_and_retains_the_last_known_identity() {
        let now = history_time();
        let mut history = PaneHistory::default();
        let mut original = observed_pane(Provider::Claude, Some(100), 1, Some("original"));
        let first = observe_card(&mut history, &mut original, now);
        let mut unknown = observed_pane(Provider::Codex, None, 2, Some("unrelated"));
        assert_eq!(
            observe_card(&mut history, &mut unknown, now + Duration::from_secs(1)).id,
            first.id
        );
        let known = &history.panes[&original.key()];
        assert_eq!(
            (known.agent, known.process, known.terminal.as_ref()),
            (Some(Provider::Claude), Some(100), Some(&1.into()))
        );
        assert_eq!(
            known.session.as_deref(),
            Some(stable_id(b"original").as_str())
        );
        let mut resumed = observed_pane(Provider::Claude, Some(200), 2, Some("original"));
        assert_eq!(
            observe_card(&mut history, &mut resumed, now + Duration::from_secs(2)).id,
            first.id
        );

        let mut history = PaneHistory::default();
        let mut unseen = observed_pane(Provider::Claude, None, 1, None);
        let id = observe_card(&mut history, &mut unseen, now).id;
        assert_ne!(id, unseen.key());
        assert_eq!(
            observe_card(&mut history, &mut original, now + Duration::from_secs(1)).id,
            id
        );
    }

    #[test]
    fn panes_returning_from_a_gap_are_checked_and_thirty_day_old_history_is_pruned() {
        let now = history_time();
        for process in [100, 200] {
            let mut history = PaneHistory::default();
            let mut original = observed_pane(Provider::Claude, Some(100), 1, Some("original"));
            let first = observe_card(&mut history, &mut original, now);
            history.observe(&mut [], now + Duration::from_secs(1));
            assert!(history.panes.contains_key(&original.key()));
            let mut returning = observed_pane(Provider::Claude, Some(process), 1, Some("original"));
            let next = observe_card(&mut history, &mut returning, now + Duration::from_secs(2));
            assert_eq!(next.id == first.id, process == 100);
            history.observe(&mut [], now + Duration::from_secs(30 * 86400 + 2));
            assert!(history.panes.is_empty());
        }
    }

    #[test]
    fn brand_new_pane_cannot_inherit_a_rollout_older_than_its_birth_interval() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("pane-birth-{}", std::process::id()));
        let file = dir.join("panes.json");
        let baseline = SystemTime::UNIX_EPOCH + Duration::from_secs(20_000);
        let mut history = PaneHistory::default();
        history.observe(&mut [], baseline);
        let mut panes = codex_panes();
        let now = baseline + Duration::from_secs(5);
        history.observe(&mut panes, now);
        let old = codex_rollout("old", baseline - Duration::from_secs(30), now);
        assert_eq!(
            matches(
                &panes,
                std::slice::from_ref(&old),
                now,
                Duration::from_secs(86400)
            ),
            [None]
        );
        history.save(&file).unwrap();
        let mut restarted = PaneHistory::load(&file).unwrap();
        let later = now + Duration::from_secs(600);
        restarted.observe(&mut panes, later);
        assert_eq!(
            matches(
                &panes,
                &[
                    old,
                    codex_rollout("new", baseline + Duration::from_secs(1), now)
                ],
                later,
                Duration::from_secs(86400)
            ),
            [Some(1)]
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn claude_global_daily_dedup_uses_one_day_for_forked_history() {
        let entry = |id, day, output| {
            serde_json::json!({
                "type": "assistant", "timestamp": day,
                "message": {"id": id, "model": "synthetic", "usage": {"input_tokens": 10, "output_tokens": output}}
            })
        };
        let mut parent = ClaudeRecords::default();
        parent.read(entry("shared", "2026-01-01T00:00:00Z", 2), false, false);
        parent.read(entry("distinct", "2026-01-03T00:00:00Z", 5), false, false);
        let mut fork = ClaudeRecords::default();
        fork.read(entry("shared", "2026-01-02T00:00:00Z", 7), false, false);
        fork.read(entry("shared", "2026-01-03T00:00:00Z", 7), false, true);
        let day = |day| chrono::NaiveDate::from_ymd_opt(2026, 1, day).unwrap();
        let totals = claude_daily([&parent, &fork].into_iter(), day(1), day(3));
        assert_eq!(
            totals,
            BTreeMap::from([(day(1), 0), (day(2), 17), (day(3), 15)])
        );
        assert_eq!(claude_session("parent".into(), &[&parent]).turns, Some(2));
        assert_eq!(claude_session("fork".into(), &[&fork]).turns, Some(1));
    }

    #[test]
    fn missing_home_hides_project_and_even_opted_in_names() {
        let mut pane = codex_panes().remove(0);
        pane.name = Some("Private sample name".into());
        let prices = BTreeMap::new();
        let mut settings = options(&prices);
        let default = join(&pane, None, &settings);
        assert!(default.name.starts_with("Codex "));
        assert_eq!(default.project.as_deref(), Some("sample-app"));
        settings.home = None;
        settings.names = true;
        let hidden = join(&pane, None, &settings);
        assert!(hidden.name.starts_with("Codex "));
        assert_eq!(hidden.project, None);
    }

    #[test]
    fn older_session_supplies_windows_missing_from_newest_valid_rates() {
        let now = "2026-01-02T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let older = Session {
            rate_at: Some(now - chrono::Duration::hours(6)),
            rates: vec![
                Rate {
                    provider: crate::model::RateProvider::Codex,
                    used_percent: 8.,
                    window_minutes: 300,
                    resets_at: None,
                },
                Rate {
                    provider: crate::model::RateProvider::Codex,
                    used_percent: 25.,
                    window_minutes: 10080,
                    resets_at: None,
                },
            ],
            ..Session::default()
        };
        let latest = Session {
            rate_at: Some(now - chrono::Duration::minutes(10)),
            rates: vec![
                Rate {
                    provider: crate::model::RateProvider::Codex,
                    used_percent: 12.,
                    window_minutes: 300,
                    resets_at: None,
                },
                Rate {
                    provider: crate::model::RateProvider::Codex,
                    used_percent: 80.,
                    window_minutes: 10080,
                    resets_at: Some(now.timestamp() - 1),
                },
            ],
            ..Session::default()
        };
        let selected = current_rates(&[latest, older], now);
        assert_eq!(
            selected
                .iter()
                .map(|rate| (rate.window_minutes, rate.used_percent))
                .collect::<Vec<_>>(),
            [(300, 12.), (10080, 25.)]
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_source_root_is_refused() {
        let link = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("source-link-{}", std::process::id()));
        std::os::unix::fs::symlink(link.parent().unwrap(), &link).unwrap();
        let result = files(&link, 1);
        let trailing = files(&link.join(""), 1);
        fs::remove_file(link).unwrap();
        assert!(result.is_err());
        assert!(trailing.is_err());
    }
    #[test]
    fn steady_state_preserves_daily_observations_without_authorizing_replacement() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 2, 20).unwrap();
        let older = today - Days::new(31);
        let original = BTreeMap::from([
            (Provider::Claude, BTreeMap::from([(today, 0), (older, 12)])),
            (Provider::Codex, BTreeMap::from([(today, 5)])),
        ]);
        let (daily, markers) = select_daily(
            original.clone(),
            &[Provider::Claude, Provider::Codex],
            today,
            None,
        );
        assert_eq!(daily, original);
        assert!(markers.is_empty());
    }

    #[test]
    fn recount_only_sends_recent_positive_days_from_complete_sources() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 2, 20).unwrap();
        let first = today - Days::new(13);
        let older = first.pred_opt().unwrap();
        let zero = today.pred_opt().unwrap();
        let future = today.succ_opt().unwrap();
        let daily = BTreeMap::from([
            (
                Provider::Claude,
                BTreeMap::from([(today, 5), (first, 8), (older, 4), (zero, 0), (future, 3)]),
            ),
            (Provider::Codex, BTreeMap::from([(today, 20)])),
        ]);
        let (daily, markers) = select_daily(daily, &[Provider::Claude], today, Some(14));
        assert_eq!(markers, [Provider::Claude]);
        assert_eq!(
            daily,
            BTreeMap::from([(Provider::Claude, BTreeMap::from([(today, 5), (first, 8)]))])
        );

        let (daily, markers) = select_daily(
            BTreeMap::from([(Provider::Claude, BTreeMap::from([(today, 0)]))]),
            &[Provider::Claude],
            today,
            Some(14),
        );
        assert!(daily.is_empty() && markers.is_empty());
    }
}
