use super::{
    DisplayOptions, Report, Source, clean, display_name, project_name, short, source_output,
    stable_id,
};
use crate::{
    config::Result,
    model::{Agent, MAX_LABEL, Provider, RETENTION_DAYS, Status},
};
use chrono::{DateTime, Days, NaiveDate, Utc};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, SystemTime},
};

const FIRST_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(300);

/// Size and modification time of the database and its write-ahead log.
type Stamp = [Option<(u64, SystemTime)>; 2];

pub(super) struct OpenBot<'a> {
    database: PathBuf,
    binary: String,
    active: Duration,
    options: &'a DisplayOptions<'a>,
    retry_at: Option<Instant>,
    backoff: Duration,
    stamp: Option<Stamp>,
    rows: Vec<Row>,
}

impl<'a> OpenBot<'a> {
    pub(super) fn new(
        database: PathBuf,
        binary: String,
        active: Duration,
        options: &'a DisplayOptions<'a>,
    ) -> Self {
        Self {
            database,
            binary,
            active,
            options,
            retry_at: None,
            backoff: Duration::ZERO,
            stamp: None,
            rows: Vec::new(),
        }
    }

    fn current_stamp(&self) -> Stamp {
        let mut wal = self.database.clone().into_os_string();
        wal.push("-wal");
        [self.database.as_path(), Path::new(&wal)].map(|path| {
            let metadata = fs::metadata(path).ok()?;
            // Reading can leave an empty log behind, which holds no changes.
            (metadata.len() > 0).then_some((metadata.len(), metadata.modified().ok()?))
        })
    }

    fn fail(&mut self, now: Instant) {
        self.backoff = if self.backoff.is_zero() {
            FIRST_BACKOFF
        } else {
            (self.backoff * 2).min(MAX_BACKOFF)
        };
        self.retry_at = Some(now + self.backoff);
        self.stamp = None;
    }

    fn query(&self) -> Result<Vec<Row>> {
        let mut uri = url::Url::from_file_path(std::path::absolute(&self.database)?)
            .map_err(|()| "Invalid OpenBot database path")?;
        uri.set_query(Some("mode=ro"));
        let mut command = Command::new(&self.binary);
        command
            .args(["-batch", "-bail", "-readonly", "-json", "-init"])
            .arg(if cfg!(windows) { "NUL" } else { "/dev/null" })
            .args(["-cmd", "PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;"])
            .arg(uri.as_str())
            .arg(query(self.options));
        let result = source_output(&mut command)?;
        if result.is_empty() {
            return Ok(Vec::new());
        }
        Ok(serde_json::from_slice(&result)?)
    }
}

impl Source for OpenBot<'_> {
    fn name(&self) -> &'static str {
        "openbot"
    }

    fn read(&mut self, report: &mut Report) -> Result<()> {
        let now = Instant::now();
        if self.retry_at.is_some_and(|at| now < at) {
            // Claude daily totals may previously have included OpenBot contributions.
            report
                .complete_daily
                .retain(|provider| *provider != Provider::Claude);
            return Ok(());
        }
        match fs::metadata(&self.database) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.stamp = None;
                return Ok(());
            }
            _ => {}
        }
        // Skip the aggregate query while neither file changed; results are re-applied with the
        // current time and the other sources' session ids.
        let stamp = self.current_stamp();
        let result = if self.stamp == Some(stamp) {
            Ok(())
        } else {
            self.query().map(|rows| {
                self.rows = rows;
                self.stamp = Some(stamp);
            })
        }
        .and_then(|()| {
            apply(
                self.rows.clone(),
                report,
                self.options,
                Utc::now(),
                self.active,
            )
        });
        if result.is_err() {
            self.fail(now);
            report
                .complete_daily
                .retain(|provider| *provider != Provider::Claude);
            return Err("OpenBot unavailable; retrying with backoff".into());
        }
        self.retry_at = None;
        self.backoff = Duration::ZERO;
        Ok(())
    }
}

fn query(options: &DisplayOptions<'_>) -> String {
    // SQL branches use fixed expressions only. Database paths are separate CLI arguments.
    let name = if options.names && options.home.is_some() {
        "json_extract(metadata, '$.name')"
    } else {
        "NULL"
    };
    let title = if options.titles {
        "json_extract(metadata, '$.title')"
    } else {
        "NULL"
    };
    let workspace = if options.home.is_some() {
        "json_extract(metadata, '$.workspacePath')"
    } else {
        "NULL"
    };
    format!(
        r#"
WITH ranked_records AS (
    SELECT agent_id, record_id, session_id, provider, occurred_at, estimated_cost_usd,
           CASE WHEN json_valid(tokens_json) THEN tokens_json ELSE '{{}}' END AS tokens,
           row_number() OVER (
                PARTITION BY record_id ORDER BY julianday(occurred_at) DESC, agent_id, session_id
           ) AS duplicate_rank
    FROM agent_usage_records WHERE record_id IS NOT NULL
),
usage AS (
    SELECT agent_id, session_id, provider, occurred_at, estimated_cost_usd,
           max(0, cast(coalesce(json_extract(tokens, '$.uncachedInput'), 0) AS INTEGER)) AS input,
           max(0, cast(coalesce(json_extract(tokens, '$.cachedInput'), 0) AS INTEGER)) AS cache_read,
           max(0, cast(coalesce(json_extract(tokens, '$.cacheCreation'), 0) AS INTEGER)) AS cache_creation,
           max(0, cast(coalesce(json_extract(tokens, '$.output'), 0) AS INTEGER)) AS output,
           row_number() OVER (
                PARTITION BY agent_id ORDER BY julianday(occurred_at) DESC, record_id
           ) AS newest
    FROM ranked_records WHERE duplicate_rank = 1
),
totals AS (
    SELECT agent_id, sum(output) AS output, sum(cache_read) AS cache_read,
           sum(estimated_cost_usd) AS cost,
           max(CASE WHEN newest = 1 THEN input + cache_read + cache_creation END) AS context,
           max(CASE WHEN newest = 1 THEN provider END) AS context_provider
    FROM usage GROUP BY agent_id
),
activity AS (
    SELECT agent_id, max(unixepoch(occurred_at)) AS latest_activity,
           count(CASE WHEN kind = 'turn' THEN 1 END) AS turns
    FROM agent_usage_activity GROUP BY agent_id
),
agents AS (
    SELECT agent_id, model, CASE WHEN json_valid(agent_json) THEN agent_json ELSE '{{}}' END AS metadata
    FROM projection_agents
),
sessions AS (
    SELECT id, max(external_session_id) AS external_session_id FROM projection_provider_sessions GROUP BY id
)
SELECT 'agent' AS kind, json_object(
    'id', cast(agents.agent_id AS TEXT), 'name', {name}, 'title', {title}, 'workspace', {workspace},
    'model', agents.model, 'latest_activity', activity.latest_activity, 'turns', coalesce(activity.turns, 0),
    'output', totals.output, 'cache_read', totals.cache_read, 'cost', totals.cost,
    'context', totals.context, 'context_provider', totals.context_provider
) AS payload
FROM agents
LEFT JOIN activity USING(agent_id)
LEFT JOIN totals USING(agent_id)
UNION ALL
SELECT 'daily', json_object(
    'day', date(occurred_at), 'provider', usage.provider,
    'session_id', cast(session_id AS TEXT), 'external_session_id', cast(sessions.external_session_id AS TEXT),
    'tokens', sum(input + cache_read + cache_creation + output)
)
FROM usage LEFT JOIN sessions ON sessions.id = usage.session_id
WHERE date(occurred_at) BETWEEN date('now', '-{RETENTION_DAYS} days') AND date('now')
GROUP BY date(occurred_at), usage.provider, usage.session_id, sessions.external_session_id
"#
    )
}

#[derive(Clone, Deserialize)]
struct Row {
    kind: String,
    payload: String,
}

#[derive(Deserialize)]
struct Card {
    id: String,
    name: Option<String>,
    title: Option<String>,
    workspace: Option<PathBuf>,
    model: Option<String>,
    latest_activity: Option<i64>,
    turns: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cost: Option<f64>,
    context: Option<u64>,
    context_provider: Option<String>,
}

#[derive(Deserialize)]
struct Day {
    day: NaiveDate,
    provider: Option<String>,
    session_id: Option<String>,
    external_session_id: Option<String>,
    tokens: u64,
}

fn apply(
    rows: Vec<Row>,
    report: &mut Report,
    options: &DisplayOptions<'_>,
    now: DateTime<Utc>,
    active: Duration,
) -> Result<()> {
    let mut agents = Vec::new();
    let mut daily = super::Daily::new();
    let today = now.date_naive();
    let cutoff = today
        .checked_sub_days(Days::new(RETENTION_DAYS))
        .unwrap_or(today);
    for row in rows {
        match row.kind.as_str() {
            "agent" => {
                let card: Card = serde_json::from_str(&row.payload)?;
                agents.push(card.into_agent(options, now.timestamp(), active));
            }
            "daily" => {
                let day: Day = serde_json::from_str(&row.payload)?;
                if day.day < cutoff
                    || day.day > today
                    || [day.session_id.as_ref(), day.external_session_id.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|id| {
                            report.claude_session_ids.contains(id)
                                || report.codex_session_ids.contains(id)
                        })
                {
                    continue;
                }
                let provider = if day.provider.as_deref() == Some("claude") {
                    Provider::Claude
                } else {
                    Provider::Other
                };
                let total = daily
                    .entry(provider)
                    .or_default()
                    .entry(day.day)
                    .or_default();
                *total = total.saturating_add(day.tokens);
            }
            _ => return Err("Unknown OpenBot projection row".into()),
        }
    }
    report.openbot_agents = Some(agents);
    for (provider, days) in daily {
        for (day, tokens) in days {
            let total = report
                .daily
                .entry(provider)
                .or_default()
                .entry(day)
                .or_default();
            *total = total.saturating_add(tokens);
        }
    }
    report.complete_daily.push(Provider::Other);
    Ok(())
}

impl Card {
    fn into_agent(self, options: &DisplayOptions<'_>, now: i64, active: Duration) -> Agent {
        let hash = stable_id(self.id.as_bytes());
        let cwd = self.workspace.as_deref().unwrap_or_else(|| Path::new(""));
        let project = self
            .workspace
            .as_deref()
            .and_then(|path| project_name(path, options.home));
        let working = self.latest_activity.is_some_and(|at| {
            now.checked_sub(at)
                .and_then(|age| u64::try_from(age).ok())
                .is_some_and(|age| age < active.as_secs())
        });
        Agent {
            id: format!("openbot-{hash}"),
            name: display_name(
                self.name.as_deref(),
                cwd,
                project.as_deref(),
                "OpenBot",
                &hash[..8],
                options,
            ),
            origin: Provider::Openbot,
            status: if working {
                Status::Working
            } else {
                Status::Idle
            },
            project,
            doing: self
                .title
                .filter(|_| options.titles)
                .map(|value| short(&value)),
            prompt: None,
            model: self.model.map(|value| clean(&value, MAX_LABEL)),
            context: self.context,
            window: if self.context_provider.as_deref() == Some("claude") {
                options.claude_window
            } else {
                None
            },
            output: self.output,
            cache_read: self.cache_read,
            turns: self.turns,
            cost: self.cost.filter(|cost| cost.is_finite() && *cost >= 0.),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn options(prices: &BTreeMap<String, crate::model::Price>) -> DisplayOptions<'_> {
        DisplayOptions {
            home: Some(Path::new("/example/accounts/local")),
            names: false,
            titles: false,
            claude_window: Some(64_000),
            prices,
        }
    }

    fn parse_fixture(rows: &[(&str, serde_json::Value)]) -> Vec<Row> {
        // sqlite3 -json returns a JSON array with the JSON projection encoded as text.
        let fixture: Vec<_> = rows
            .iter()
            .map(|(kind, payload)| json!({"kind": kind, "payload": payload.to_string()}))
            .collect();
        serde_json::from_slice(&serde_json::to_vec(&fixture).unwrap()).unwrap()
    }

    #[test]
    fn projection_rows_enrich_cards_and_apply_privacy_and_activity_boundaries() {
        let now: DateTime<Utc> = "2026-12-18T12:00:00Z".parse().unwrap();
        let fixtures = [
            (
                "agent",
                json!({
                    "id":"synthetic-1","name":"Private label","title":"Private title",
                    "workspace":"/example/accounts/local","model":"sample-model",
                    "latest_activity": now.timestamp() - 89, "turns":2,
                    "output":7,"cache_read":15,"cost":0.012,"context":30,"context_provider":"claude"
                }),
            ),
            (
                "agent",
                json!({
                    "id":"synthetic-2","name":"Sample","workspace":"/example/sample-app",
                    "latest_activity": now.timestamp() - 90,"context":3,"context_provider":"opencode"
                }),
            ),
            (
                "agent",
                json!({"id":"synthetic-3","workspace":"/example/accounts","latest_activity":now.timestamp() + 1}),
            ),
            ("agent", json!({"id":"synthetic-4"})),
        ];
        let prices = BTreeMap::new();
        let mut privacy = options(&prices);
        let mut report = Report::default();
        apply(
            parse_fixture(&fixtures),
            &mut report,
            &privacy,
            now,
            Duration::from_secs(90),
        )
        .unwrap();
        let [first, second, third, fourth] = report.openbot_agents.as_deref().unwrap() else {
            panic!("expected four cards")
        };
        assert!(first.id.starts_with("openbot-"));
        assert_eq!(first.origin, Provider::Openbot);
        assert!(first.name.starts_with("OpenBot "));
        assert!(first.project.is_none() && first.doing.is_none());
        assert_eq!(
            (
                first.output,
                first.cache_read,
                first.cost,
                first.turns,
                first.context,
                first.window
            ),
            (
                Some(7),
                Some(15),
                Some(0.012),
                Some(2),
                Some(30),
                Some(64_000)
            )
        );
        assert_eq!(first.status, Status::Working);
        assert_eq!(second.status, Status::Idle);
        assert_eq!(second.project.as_deref(), Some("sample-app"));
        assert!(second.window.is_none());
        assert_eq!(third.status, Status::Idle);
        assert!(third.project.is_none());
        assert_eq!(fourth.status, Status::Idle);
        let serialized = serde_json::to_string(first).unwrap();
        assert!(
            !serialized.contains("Private")
                && !serialized.contains("/example/")
                && !serialized.contains("synthetic-1")
        );

        privacy.names = true;
        privacy.titles = true;
        apply(
            parse_fixture(&fixtures),
            &mut report,
            &privacy,
            now,
            Duration::from_secs(90),
        )
        .unwrap();
        let first = &report.openbot_agents.as_ref().unwrap()[0];
        assert_eq!(first.name, "Private label");
        assert_eq!(first.doing.as_deref(), Some("Private title"));
    }

    #[test]
    fn projected_daily_rows_map_providers_and_skip_both_claude_session_identifiers() {
        let now: DateTime<Utc> = "2026-12-18T12:00:00Z".parse().unwrap();
        let row = |provider, session, external, tokens| {
            (
                "daily",
                json!({
                    "day":"2026-12-18","provider":provider,"session_id":session,
                    "external_session_id":external,"tokens":tokens
                }),
            )
        };
        let mut report = Report::default();
        report.claude_session_ids.insert("already-read".into());
        report.codex_session_ids.insert("codex-rollout".into());
        report
            .daily
            .entry(Provider::Claude)
            .or_default()
            .insert(now.date_naive(), 90);
        let prices = BTreeMap::new();
        apply(
            parse_fixture(&[
                row("claude", "private-id", Some("already-read"), 80),
                row("opencode", "already-read", None, 30),
                row("claude", "independent", None, 18),
                row("opencode", "other", None, 5),
                row("opencode", "local", Some("codex-rollout"), 700),
                row("codex", "codex-rollout", None, 900),
            ]),
            &mut report,
            &options(&prices),
            now,
            Duration::from_secs(90),
        )
        .unwrap();
        assert_eq!(report.daily[&Provider::Claude][&now.date_naive()], 108);
        assert_eq!(report.daily[&Provider::Other][&now.date_naive()], 5);
    }

    #[test]
    fn absent_database_is_silent_and_failures_back_off_then_retry() {
        let directory = fixture_directory("missing-bin");
        let db = directory.join("synthetic.db");
        let prices = BTreeMap::new();
        let privacy = options(&prices);
        let mut source = OpenBot::new(
            db.clone(),
            directory.join("missing-sqlite").display().to_string(),
            Duration::from_secs(90),
            &privacy,
        );
        let mut report = Report::default();
        let today = Utc::now().date_naive();
        report
            .daily
            .entry(Provider::Codex)
            .or_default()
            .insert(today, 4);
        assert!(source.read(&mut report).is_ok());
        assert!(source.retry_at.is_none() && report.openbot_agents.is_none());
        fs::write(&db, b"fixture").unwrap();
        assert!(source.read(&mut report).is_err());
        assert_eq!(source.backoff, Duration::from_secs(5));
        // Inside the backoff interval nothing is attempted and the read is quiet.
        assert!(source.read(&mut report).is_ok());
        assert_eq!(source.backoff, Duration::from_secs(5));
        assert_eq!(report.daily[&Provider::Codex][&today], 4);
        for seconds in [10, 20, 40, 80, 160, 300, 300] {
            source.retry_at = Some(Instant::now());
            assert!(source.read(&mut report).is_err());
            assert_eq!(source.backoff, Duration::from_secs(seconds));
        }
        fs::remove_dir_all(directory).unwrap();
    }

    fn fixture_directory(label: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("openbot-{label}-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn sqlite_projection_deduplicates_records_and_backs_off_on_schema_change() {
        if Command::new("sqlite3").arg("--version").output().is_err() {
            return;
        }
        let directory = fixture_directory("sqlite");
        let db = directory.join("synthetic # fixture.db");
        let setup = r#"
PRAGMA journal_mode=WAL;
CREATE TABLE projection_agents(agent_id TEXT, thread_id TEXT, model TEXT, updated_at TEXT, sort_order INT, agent_json TEXT);
CREATE TABLE projection_provider_sessions(id TEXT, thread_id TEXT, provider TEXT, external_session_id TEXT, model TEXT, effort TEXT, state TEXT, created_at TEXT, updated_at TEXT);
CREATE TABLE agent_usage_records(agent_id TEXT, record_id TEXT, session_id TEXT, turn_id TEXT, provider TEXT, model TEXT, occurred_at TEXT, tokens_json TEXT, estimated_cost_usd REAL, rate_basis TEXT);
CREATE TABLE agent_usage_activity(agent_id TEXT, activity_id TEXT, session_id TEXT, turn_id TEXT, provider TEXT, model TEXT, kind TEXT, occurred_at TEXT);
INSERT INTO projection_agents VALUES ('agent', 'thread', 'model', NULL, 0, '{"name":"example", "workspacePath":"/example/sample-app", "title":"test title", "description":"secret", "preview":"secret"}');
INSERT INTO projection_provider_sessions VALUES ('local-session','thread','claude','native-session',NULL,NULL,'active',NULL,NULL);
INSERT INTO agent_usage_records VALUES
('agent','duplicate','local-session',NULL,'claude',NULL,strftime('%Y-%m-%dT%H:%M:%fZ','now','-10 seconds'),'{"uncachedInput":4,"cachedInput":2,"cacheCreation":1,"output":9}',0.02,NULL),
('agent','duplicate','local-session',NULL,'claude',NULL,strftime('%Y-%m-%dT%H:%M:%fZ','now','-30 seconds'),'{"output":99}',0.2,NULL),
('agent','unique','fallback',NULL,'opencode',NULL,strftime('%Y-%m-%dT%H:%M:%fZ','now','-20 seconds'),'{"output":2}',0.03,NULL);
INSERT INTO agent_usage_activity VALUES
('agent','1',NULL,NULL,NULL,NULL,'turn',strftime('%Y-%m-%dT%H:%M:%fZ','now')),
('agent','2',NULL,NULL,NULL,NULL,'assistant',strftime('%Y-%m-%dT%H:%M:%fZ','now'));
"#;
        let execute = |sql| {
            let result = Command::new("sqlite3")
                .args(["-init", if cfg!(windows) { "NUL" } else { "/dev/null" }])
                .arg(&db)
                .arg(sql)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "synthetic SQL failed: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        execute(setup);
        let original = fs::read(&db).unwrap();
        let prices = BTreeMap::new();
        let privacy = options(&prices);
        let mut source = OpenBot::new(
            db.clone(),
            "sqlite3".into(),
            Duration::from_secs(90),
            &privacy,
        );
        let mut report = Report::default();
        report.claude_session_ids.insert("native-session".into());
        source.read(&mut report).unwrap();
        let mut wal = db.clone().into_os_string();
        wal.push("-wal");
        let wal = Path::new(&wal);
        if !wal.exists() {
            fs::write(wal, []).unwrap();
        }
        let card = &report.openbot_agents.as_ref().unwrap()[0];
        assert_eq!(
            (card.output, card.cache_read, card.context, card.turns),
            (Some(11), Some(2), Some(7), Some(1))
        );
        assert_eq!(card.cost, Some(0.05));
        assert_eq!(card.status, Status::Working);
        assert!(card.doing.is_none());
        assert!(!report.daily.contains_key(&Provider::Claude));
        assert_eq!(report.daily[&Provider::Other].values().sum::<u64>(), 2);
        assert_eq!(fs::read(&db).unwrap(), original);

        // Unchanged files reuse the last rows without running the query again.
        source.binary = directory.join("missing-sqlite").display().to_string();
        let mut report = Report::default();
        source.read(&mut report).unwrap();
        assert_eq!(report.openbot_agents.as_ref().unwrap().len(), 1);
        assert!(source.retry_at.is_none());
        // A database change forces a query, which fails here and starts a retry backoff.
        execute(
            "INSERT INTO agent_usage_activity VALUES ('agent','3',NULL,NULL,NULL,NULL,'turn',strftime('%Y-%m-%dT%H:%M:%fZ','now'));",
        );
        assert!(source.read(&mut Report::default()).is_err());
        assert!(source.retry_at.is_some());
        source.binary = "sqlite3".into();
        source.retry_at = None;
        let mut report = Report::default();
        source.read(&mut report).unwrap();
        assert_eq!(report.openbot_agents.as_ref().unwrap()[0].turns, Some(2));

        execute("DROP TABLE agent_usage_activity;");
        let mut report = Report::default();
        report
            .daily
            .entry(Provider::Codex)
            .or_default()
            .insert(Utc::now().date_naive(), 5);
        assert!(source.read(&mut report).is_err());
        assert!(source.retry_at.is_some());
        assert!(source.read(&mut report).is_ok());
        assert_eq!(report.daily[&Provider::Codex].values().sum::<u64>(), 5);
        assert!(report.openbot_agents.is_none());
        fs::remove_dir_all(directory).unwrap();
    }
}
