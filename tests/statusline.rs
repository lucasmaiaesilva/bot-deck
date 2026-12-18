use chrono::Utc;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

struct StateDir(PathBuf);

impl StateDir {
    fn new(label: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("statusline-{label}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bot-deck"));
        command.env("BOT_DECK_STATE_DIR", &self.0);
        command
    }

    fn statusline(&self, input: &[u8], args: &[&str]) -> Output {
        let mut child = self
            .command()
            .arg("statusline")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        output
    }

    fn cache(&self) -> PathBuf {
        self.0.join("claude-limits.json")
    }
}

impl Drop for StateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn statusline_displays_model_and_context_and_stores_only_allowed_observations() {
    let state = StateDir::new("private-cache");
    let now = Utc::now().timestamp();
    let input = json!({
        "model": {"display_name": "Fictional Model", "id": "ignored-model"},
        "context_window": {"used_percentage": 42},
        "session_id": "private-session",
        "cwd": "/example/private-project",
        "rate_limits": {
            "five_hour": {"used_percentage": 20.5, "resets_at": now + 600, "extra": "ignored"},
            "seven_day": {"used_percentage": 31, "resets_at": now + 3600},
            "spend_limit": {"used_percentage": 60, "resets_at": now + 600}
        }
    });
    let output = state.statusline(&serde_json::to_vec(&input).unwrap(), &[]);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Fictional Model · context 42%\n"
    );
    let stored: Value = serde_json::from_slice(&fs::read(state.cache()).unwrap()).unwrap();
    let observed_at = stored["observed_at"].as_i64().unwrap();
    assert!((now..=Utc::now().timestamp()).contains(&observed_at));
    assert_eq!(
        stored,
        json!({
            "observed_at": observed_at,
            "rate_limits": {
                "five_hour": {"used_percentage": 20.5, "resets_at": now + 600},
                "seven_day": {"used_percentage": 31.0, "resets_at": now + 3600}
            }
        })
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(state.cache()).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn missing_and_malformed_limits_exit_successfully_without_writing_or_erasing_cache() {
    let state = StateDir::new("absent-cache");
    let incomplete = br#"{"model":{"display_name":"Fictional Model"},"rate_limits":{"five_hour":{"used_percentage":"unknown"},"seven_day":{"used_percentage":101}}}"#;
    assert_eq!(
        state.statusline(incomplete, &[]).stdout,
        b"Fictional Model\n"
    );
    assert_eq!(state.statusline(b"not JSON", &[]).stdout, b"Claude Code\n");
    assert!(!state.cache().exists());

    state.statusline(
        br#"{"rate_limits":{"five_hour":{"used_percentage":20}}}"#,
        &[],
    );
    let previous = fs::read(state.cache()).unwrap();
    assert_eq!(state.statusline(b"{}", &[]).stdout, b"Claude Code\n");
    assert_eq!(previous, fs::read(state.cache()).unwrap());
}

#[cfg(unix)]
#[test]
fn wrap_forwards_original_stdin_and_preserves_wrapped_output() {
    let state = StateDir::new("wrap");
    let input = b"{ \"model\": { \"display_name\": \"Fictional Model\" }, \"rate_limits\": { \"five_hour\": { \"used_percentage\": 20 } } }\n";
    let output = state.statusline(input, &["--wrap", "printf 'wrapped: '; /bin/cat"]);
    assert_eq!(output.stdout, [b"wrapped: ".as_slice(), input].concat());
    assert!(state.cache().is_file());
}

#[cfg(unix)]
#[test]
fn wrap_timeout_and_oversize_output_fall_back_to_generic_line() {
    let state = StateDir::new("wrap-fallback");
    let input =
        br#"{"model":{"display_name":"Fictional Model"},"context_window":{"used_percentage":7}}"#;
    let started = std::time::Instant::now();
    let slow = state.statusline(
        input,
        &[
            "--wrap",
            "printf partial; sleep 5",
            "--wrap-timeout-ms",
            "200",
        ],
    );
    assert_eq!(slow.stdout, "Fictional Model · context 7%\n".as_bytes());
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    // A generous timeout lets a slower wrapper finish.
    let patient = state.statusline(
        input,
        &[
            "--wrap",
            "sleep 0.3; echo done",
            "--wrap-timeout-ms",
            "3000",
        ],
    );
    assert_eq!(patient.stdout, b"done\n");
    let big = state.statusline(input, &["--wrap", "head -c 70000 /dev/zero"]);
    assert_eq!(big.stdout, "Fictional Model · context 7%\n".as_bytes());
    let huge = vec![b' '; 1024 * 1024 + 10];
    let oversized = state.statusline(&huge, &["--wrap", "echo wrapped"]);
    assert_eq!(oversized.stdout, b"Claude Code\n");
}

#[test]
fn claude_limits_source_expires_each_window_and_ignores_past_resets() {
    let state = StateDir::new("collector-expiry");
    let now = Utc::now().timestamp();
    fs::write(
        state.cache(),
        serde_json::to_vec(&json!({
            "observed_at": now - 6 * 3600,
            "rate_limits": {
                "five_hour": {"used_percentage": 20, "resets_at": now + 3600},
                "seven_day": {"used_percentage": 30, "resets_at": now + 3 * 86400}
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let snapshot = || {
        let output = state
            .command()
            .args(["collect", "--once", "--dry-run"])
            .env("BOT_DECK_ENABLE_HERDR", "false")
            .env("BOT_DECK_ENABLE_CLAUDE", "false")
            .env("BOT_DECK_ENABLE_CODEX", "false")
            .env("BOT_DECK_ENABLE_OPENBOT", "false")
            .env("BOT_DECK_ENABLE_CLAUDE_LIMITS", "true")
            .output()
            .unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    assert_eq!(
        snapshot()["rates"],
        json!([{
            "provider": "claude", "used_percent": 30.0, "window_minutes": 10080, "resets_at": now + 3 * 86400,
        }])
    );

    fs::write(
        state.cache(),
        serde_json::to_vec(&json!({
            "observed_at": now,
            "rate_limits": {"seven_day": {"used_percentage": 31, "resets_at": now - 1}}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(snapshot()["rates"], json!([]));
}
