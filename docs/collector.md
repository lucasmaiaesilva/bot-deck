# Collector setup

Herdr is a terminal workspace for running and monitoring coding agents. Run the collector under the user who owns the transcripts and can reach its socket. [Herdr](https://herdr.dev)

Give each reporting machine a unique alias. A collector only needs outbound access to the deck.

## Run by hand

Load the settings below from a private environment file or export them in a shell. The binary reads the process environment. A shell-readable file containing assignments can be loaded with `set -a`, `. ./collector.env`, and `set +a`.

```sh
export BOT_DECK_SERVER_URL=https://deck.example.test
export BOT_DECK_MACHINE=dev-node
bot-deck collect --once --dry-run
bot-deck collect --once
bot-deck collect
```

The dry run needs neither a destination nor a token. The second command sends one snapshot and exits with an error if delivery fails. The third retries delivery on subsequent collection cycles. A source can fail independently, so a successful POST can carry an incomplete snapshot. If running from a checkout, substitute `cargo run --locked -- collect` for `bot-deck collect`.

## Recount daily totals once

Use a recount after upgrading to correct inflated history where the source logs are still available. Load the same server URL, token, machine alias, and log roots you use for ordinary reporting.

```sh
bot-deck collect --recount --dry-run
bot-deck collect --recount
```

`--recount` implies `--once`. The default covers 14 UTC dates including today. Set `--recount-days N` to choose 1–63 dates, and extend the window only if you can confirm the logs still cover those dates. The collector submits only positive totals from completed source scans within that window. The command reports how many provider-days it sent, or would send during a dry run. Ordinary collection continues to merge daily totals by maximum for every provider.

## Environment reference

These are the collector settings. The [README configuration table](../README.md#configuration) also covers the server-side settings for bind, storage, TTL, and budgets. Paths shown below are fictional.

| Variable | Default | Example and effect |
| --- | --- | --- |
| `BOT_DECK_SERVER_URL` | Required for delivery | `https://deck.example.test` is the base URL. The collector appends `/api/ingest`. Use HTTP(S) with no embedded credentials, query, or fragment. |
| `BOT_DECK_INGEST_TOKEN` | Required for delivery | Set privately to the same value as on the server, e.g. a token generated with `openssl rand -hex 32`. |
| `BOT_DECK_MACHINE` | Required for delivery | `dev-node`. Use up to 80 letters, digits, hyphens, or underscores. Use `local` only for dry runs. Sharing an alias combines reports into a single partition and can overwrite recounted totals. |
| `BOT_DECK_INTERVAL_SECS` | `5` | `10` waits ten seconds between completed collection cycles. Values below one are clamped to one second. |
| `BOT_DECK_ENABLE_HERDR` | `true` | `false` disables discovery and leaves `agents` null. |
| `BOT_DECK_ENABLE_CLAUDE` | `true` | `false` skips Claude usage files. |
| `BOT_DECK_ENABLE_CLAUDE_LIMITS` | `true` | `false` skips the Claude status-line quota cache. |
| `BOT_DECK_ENABLE_CODEX` | `true` | `false` skips Codex usage files and quota observations. |
| `BOT_DECK_ENABLE_OPENBOT` | `true` | `false` skips OpenBot discovery and usage. |
| `BOT_DECK_OPENBOT_DB` | `~/Library/Application Support/OpenBot/openbot.db` | `/example/openbot/openbot.db` overrides the local SQLite database. |
| `BOT_DECK_SQLITE_BIN` | `sqlite3` | `/example/bin/sqlite3` uses an explicit CLI executable path. |
| `BOT_DECK_OPENBOT_ACTIVE_SECS` | `90` | `120` considers activity younger than two minutes to be working. |
| `BOT_DECK_HERDR_BIN` | `herdr` | `/example/bin/herdr` uses that executable directly. An executable name is resolved on PATH. |
| `BOT_DECK_CLAUDE_DIR` | `~/.claude/projects` | `/example/logs/claude/projects` overrides the Claude log root. |
| `BOT_DECK_CODEX_DIR` | `~/.codex/sessions` | `/example/logs/codex/sessions` overrides the Codex log root. |
| `BOT_DECK_CODEX_MATCH_MAX_AGE_SECS` | `5356800` (62 days) | `604800` limits matches to rollouts modified within the last seven days. |
| `BOT_DECK_STATE_DIR` | OS cache directory | `/example/cache/bot-deck` stores pane history and Claude quota observations. Use the same directory for collector and status-line commands. |
| `BOT_DECK_CLAUDE_CONTEXT_WINDOW` | Unset | `64000` sets a single window of 64,000 tokens for every Claude card on this collector. |
| `BOT_DECK_SHARE_NAMES` | `false` | `true` opts into sharing custom pane names when `HOME` is available. |
| `BOT_DECK_SHARE_PROMPTS` | `false` | `true` shares the latest prompt in the supported source format. |
| `BOT_DECK_SHARE_TITLES` | `false` | `true` shares a terminal title or the Claude AI title fallback. |
| `BOT_DECK_PRICES_JSON` | Unset | A JSON object keyed by exact model name. See [price table](#price-table). |

Use `true` or `1` to enable a boolean. For explicit source paths, use full paths or shell-expanded paths. A literal tilde in an environment value is not expanded by the binary. The built-in log paths are resolved using the account’s home environment.

## Collect OpenBot agents

If the database exists, the collector uses the SQLite CLI on the agent machine to read it in read-only mode. Make sure the collector user and its PATH can access the database and the CLI. Use `BOT_DECK_OPENBOT_DB` for a non-default location or `BOT_DECK_SQLITE_BIN` for a service environment with a restricted PATH. If the query fails, the collector logs one source warning and continues with the other adapters. The adapter retries automatically after 5 seconds, doubling up to 5 minutes, so no restart is needed after correcting the SQLite path or schema. [OpenBot source reference](sources.md#openbot)

## Collector state directory

By default the collector stores `panes.json` under `bot-deck` in the OS cache directory. On macOS this is `~/Library/Caches`; on Windows it is `LOCALAPPDATA`; elsewhere it uses an absolute `XDG_CACHE_HOME` or falls back to `~/.cache`. Use `BOT_DECK_STATE_DIR` to override the location. Use one collector per state directory.

The file stores hashed pane and card IDs, local observation timestamps, provider, foreground process group, terminal ID, and a hash of the Herdr session ID. The collector updates it after successful discovery, including during a dry run. It reads the foreground group and shell PID from Herdr’s `pane process-info` response. A shell-only or unavailable process reading preserves the last known card ID. After a failed process query, the collector skips the remaining process queries until the next snapshot. Process arguments and command lines are ignored.

The card ID follows the running agent through session clears and collector restarts. Another foreground process in the same terminal gets a new ID. When Herdr changes the terminal ID after a restart, the same session can preserve the card ID across the process change. The collector waits up to 30 seconds if that session is temporarily unavailable. Short discovery gaps keep pane history for the return check. Entries expire after 30 days without a sighting. On upgrade, legacy pane IDs are preserved for panes present in the first successful snapshot.

The first successful snapshot establishes a baseline so agents already running can join older rollouts. When a new occupant appears later, the previous successful snapshot bounds how early a matching Codex rollout could have started. Subsequent collector restarts retain that bound. Missing or unreadable history starts a new baseline. If no cache directory can be resolved, observation history stays in memory.

## Collect Claude usage limits

Follow the [Claude usage limits setup](../README.md#claude-usage-limits) to run `bot-deck statusline` through Claude Code. Claude quotas refresh only when a Claude Code session is open, rendering its status line, and receiving limits. Run the status line and collector as the same user with the same `BOT_DECK_STATE_DIR` so the collector can read the private cache. Set `BOT_DECK_ENABLE_CLAUDE_LIMITS=false` to stop reporting these observations. [Official Claude Code status-line documentation](https://code.claude.com/docs/en/statusline)

The status line keeps the previous observation when input is missing or malformed. A dry run after the hook renders can confirm how many Claude windows are available without printing the rest of the snapshot.

```sh
bot-deck collect --once --dry-run | jq '[.rates[] | select(.provider == "claude")] | length'
```

`--wrap` runs an existing command through the platform shell, sends it the original stdin, and displays its stdout. The hook accepts up to 1 MiB of input and waits up to `--wrap-timeout-ms` milliseconds (default 5000, maximum 60000) for a wrapper. If a wrapper fails to start, times out, or exceeds 64 KiB of output, or if the input exceeds 1 MiB, bot-deck prints only its built-in short status line and discards any partial wrapper output.

## Verify discovery and privacy

Run as the intended collector user. Check source warnings on stderr. Inspect only structural information from the dry run, especially when using personal sessions.

```sh
BOT_DECK_SHARE_PROMPTS=false BOT_DECK_SHARE_TITLES=false \
  bot-deck collect --once --dry-run | jq '{
    fields: keys,
    discovery_available: (.agents != null),
    agent_count: (.agents // [] | length),
    usage_providers: (.daily | keys),
    rate_windows: (.rates | length),
    shared_text_count: (.agents // [] | map(select(.prompt != null or .doing != null)) | length)
  }'
```

A null discovery field indicates unavailable or disabled Herdr. An empty array means discovery succeeded but yielded no supported panes. A populated array may still lack metrics on some cards if the session join failed or the log lacks those measurements. With prompt and title sharing off, the shared-text count should be zero. The collector also prints counts of Claude files read, including the subagent subset, on stderr during dry runs. Custom pane names are hidden by default. Check `/api/state` after a deliberate one-shot delivery to confirm the expected machine appears.

## Price table

Set `BOT_DECK_PRICES_JSON` to a JSON object whose keys exactly match the model strings in the logs. Supply prices in USD per million tokens. These example prices are fictional.

```sh
export BOT_DECK_PRICES_JSON='{"fictional-model":{"input":1,"cache_read":0.1,"cache_creation":1.25,"output":4}}'
```

Claude estimates each observed model’s logged usage and sums the estimates when pricing is available. Codex estimates its cumulative counts using the latest model, subtracting cached tokens from the regular input bucket. A Codex session that changed models can therefore differ from itemized billing.

## Herdr under a user service

Service managers often use a smaller PATH and a different environment from an interactive shell. Find the executable path in the working shell using `command -v herdr` and set `BOT_DECK_HERDR_BIN` to that absolute path. Give the service the same applicable Herdr socket configuration as the interactive command and verify access under the same user. A correct executable path still requires a reachable Herdr instance. Keep each service environment file private.

### macOS launchd example

The following user LaunchAgent example uses a shell-readable environment file. Replace both `/example/...` paths with yours. Use quoted shell assignments for values like the price table.

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>example.bot-deck.collect</string>
  <key>ProgramArguments</key>
  <array>
    <string>/bin/sh</string>
    <string>-c</string>
    <string>set -a; . /example/private/bot-deck.env; exec /example/bin/bot-deck collect</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict>
</plist>
```

### Linux systemd user example

Use a private systemd-format environment file containing plain assignments. Replace the executable and environment-file locations if needed. The unit runs as the user who owns it.

```ini
[Unit]
Description=bot-deck collector

[Service]
Type=simple
EnvironmentFile=%h/.config/bot-deck/collector.env
ExecStart=%h/.local/bin/bot-deck collect
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
```

## Rotate the ingest token

1. Generate a new private token and prepare the new value on the server and collectors without putting it in source or logs.
2. Update the server setting and restart or redeploy the server with its existing data directory. The server accepts only the current token.
3. Update and restart each collector with the new secret. Expect a brief reporting gap while server and collectors use different values.
4. Verify an authenticated `collect --once` and check that live state recovers on the intended machine alias. If the old token was exposed, retire it everywhere it was reused.
