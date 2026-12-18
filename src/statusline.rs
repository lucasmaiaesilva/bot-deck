use crate::{
    config,
    model::{FIVE_HOUR_MINUTES, Rate, RateProvider, WEEKLY_MINUTES},
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub const CACHE_FILE: &str = "claude-limits.json";
const MAX_INPUT: usize = 1024 * 1024;
const MAX_CACHE: u64 = 4096;
const MAX_WRAPPED_OUTPUT: u64 = 64 * 1024;
pub const DEFAULT_WRAP_TIMEOUT_MS: u64 = 5000;

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Limit {
    used_percentage: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    resets_at: Option<i64>,
}

#[derive(Deserialize, Serialize)]
struct Observation {
    observed_at: i64,
    rate_limits: Limits,
}

#[derive(Deserialize, Serialize)]
struct Limits {
    #[serde(skip_serializing_if = "Option::is_none")]
    five_hour: Option<Limit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seven_day: Option<Limit>,
}

fn observed_limits(value: &Value, observed_at: i64) -> Option<Observation> {
    let parse = |key| {
        Limit::deserialize(&value["rate_limits"][key])
            .ok()
            .filter(|limit| (0.0..=100.0).contains(&limit.used_percentage))
    };
    let rate_limits = Limits {
        five_hour: parse("five_hour"),
        seven_day: parse("seven_day"),
    };
    (rate_limits.five_hour.is_some() || rate_limits.seven_day.is_some()).then_some(Observation {
        observed_at,
        rate_limits,
    })
}

fn short_line(value: &Value) -> String {
    let model: String = value["model"]["display_name"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(48)
        .collect();
    let model = if model.is_empty() {
        "Claude Code"
    } else {
        &model
    };
    match value["context_window"]["used_percentage"].as_f64() {
        Some(percent) if (0.0..=100.0).contains(&percent) => {
            format!("{model} · context {percent:.0}%\n")
        }
        _ => format!("{model}\n"),
    }
}

fn save(directory: &Path, observation: &Observation) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let path = directory.join(CACHE_FILE);
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let result = serde_json::to_writer(&mut file, observation).map_err(io::Error::other);
    drop(file);
    let result = result.and_then(|()| fs::rename(&temp, &path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

pub fn read_rates(path: &Path, now: i64) -> Vec<Rate> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(observation) = serde_json::from_reader::<_, Observation>(file.take(MAX_CACHE + 1))
    else {
        return Vec::new();
    };
    [
        (FIVE_HOUR_MINUTES, observation.rate_limits.five_hour),
        (WEEKLY_MINUTES, observation.rate_limits.seven_day),
    ]
    .into_iter()
    .filter_map(|(window_minutes, limit)| {
        let limit = limit?;
        let rate = Rate {
            provider: RateProvider::Claude,
            window_minutes,
            used_percent: limit.used_percentage,
            resets_at: limit.resets_at,
        };
        ((0.0..=100.0).contains(&rate.used_percent)
            && rate.is_valid_at(now)
            && rate.within_window(observation.observed_at, now))
        .then_some(rate)
    })
    .collect()
}

fn wrapped_output(command: &str, input: Vec<u8>, timeout: Duration) -> Option<Vec<u8>> {
    let mut shell = if cfg!(windows) {
        let mut shell = Command::new("cmd.exe");
        shell.args(["/D", "/C"]);
        shell
    } else {
        let mut shell = Command::new("/bin/sh");
        shell.arg("-c");
        shell
    };
    let mut child = shell
        .arg(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let (send, receive) = mpsc::channel();
    // Drive both pipes concurrently so commands can return output before consuming stdin.
    thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    thread::spawn(move || {
        let mut output = Vec::new();
        let result = stdout.take(MAX_WRAPPED_OUTPUT + 1).read_to_end(&mut output);
        let _ = send.send(
            result
                .ok()
                .filter(|&size| size as u64 <= MAX_WRAPPED_OUTPUT)
                .map(|_| output),
        );
    });
    let start = Instant::now();
    while start.elapsed() < timeout {
        match child.try_wait() {
            Ok(Some(_)) => {
                return receive
                    .recv_timeout(timeout.saturating_sub(start.elapsed()))
                    .ok()
                    .flatten();
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

pub fn run(wrap: Option<&str>, wrap_timeout: Duration) {
    let mut input = Vec::new();
    let readable = io::stdin()
        .take(MAX_INPUT as u64 + 1)
        .read_to_end(&mut input)
        .is_ok()
        && input.len() <= MAX_INPUT;
    let parsed: Value = if readable {
        serde_json::from_slice(&input).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    if let Some(observation) = observed_limits(&parsed, Utc::now().timestamp())
        && let Some(directory) = config::state_dir()
    {
        let _ = save(&directory, &observation);
    }
    let output = wrap
        .filter(|_| readable)
        .and_then(|command| wrapped_output(command, input, wrap_timeout))
        .unwrap_or_else(|| short_line(&parsed).into_bytes());
    let _ = io::stdout().lock().write_all(&output);
}
