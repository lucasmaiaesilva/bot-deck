# bot-deck

A tiny, self-hosted dashboard that turns your coding agents into pixel pets. Watch which agents are working, which are waiting for you, and how much context and token usage they report. One Rust binary serves the dashboard and runs collectors. The browser needs no build step, CDN, or external assets. Fonts are not bundled. Body text falls back to system monospace and headings use the system UI font.

![Desktop demo with seven agents, a selected agent, and three token widgets](docs/screenshots/desktop.png)

<img src="docs/screenshots/phone.png" alt="Phone grid with two agent columns" width="220"> <img src="docs/screenshots/phone-detail.png" alt="Full-screen phone detail for the selected agent" width="220">

## 60-second quick start

Run either demo command from the repository root and open `http://localhost:8787`. The first build downloads dependencies and may take a few minutes.

**Docker**

```sh
docker build -t bot-deck .
docker run --rm -p 127.0.0.1:8787:8787 bot-deck serve --demo
```

**Cargo** · Rust 1.95 or newer

```sh
cargo run --locked -- serve --demo
```

For live data, start a server with a shared ingest token.

```sh
cp .env.example .env
# Set BOT_DECK_INGEST_TOKEN in .env to a private random value, e.g. from openssl rand -hex 32.
set -a
. ./.env
set +a
cargo run --locked -- serve
# Or start the server with docker compose up --build -d.
```

In another terminal on each agent machine, load the same token into the environment and run the collector. Set a unique machine alias on each host and point it at your private server. Delivery requires an explicit alias other than `local`.

```sh
set -a
. ./.env
set +a
BOT_DECK_MACHINE=dev-node cargo run --locked -- collect
```

Use `collect --once --dry-run` to inspect a single JSON snapshot locally. Use `collect --once` to send one snapshot and exit.

[CI workflow](.github/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

## Why bot-deck

When several agents share your attention, a glance should tell you which one needs a reply. bot-deck brings those states and their usage to one page you can keep open on a phone or spare screen. Run the demo to see it in action, then point your collectors at a server you control.

## Contents

- [Quick start](#60-second-quick-start)
- [How it works](#how-it-works)
- [What each number means](#what-each-number-means)
- [Sources](#sources)
- [Configuration](#configuration)
- [Claude usage limits](#claude-usage-limits)
- [Agent states](#agent-states)
- [Security model](#security-model)
- [Troubleshooting](#troubleshooting)
- [FAQ](#faq)
- [Contributing](#contributing)
- [Roadmap](#roadmap)

## How it works

A collector runs on each agent machine and asks Herdr, a terminal workspace for running and monitoring coding agents, which panes are active. It joins those panes to local Claude Code and Codex session logs, then sends one snapshot to the server. The server keeps the latest live state per machine in memory and saves daily usage totals and robot looks to disk. Your browser polls the server for compact cards, totals, and quota bars, and fetches full details for the selected card. If a collector stops reporting, its cards dim and then disappear. [Herdr](https://herdr.dev)

```mermaid
flowchart LR
    H[Herdr snapshot] --> C[Collector per machine]
    A[Claude Code JSONL] --> C
    X[Codex JSONL] --> C
    L[Claude status-line cache] --> C
    O[OpenBot SQLite projections] --> C
    C -->|Bearer-authenticated snapshot| S[bot-deck serve]
    S --> M[Live machine state in memory]
    S --> D[Daily token totals and robot looks on disk]
    B[Browser] -->|Polls state| S
```

See the [architecture and snapshot schemas](docs/architecture.md) or the [HTTP API reference](docs/api.md).

## What each number means

| Number | Source and calculation |
| --- | --- |
| Context | Claude uses the latest eligible assistant record’s `input_tokens + cache_read_input_tokens + cache_creation_input_tokens`. Codex uses the last reported `info.last_token_usage.input_tokens`. The browser divides by the reported window when it is positive. Codex can supply the window through session metadata, turn context, or a token event. Set `BOT_DECK_CLAUDE_CONTEXT_WINDOW` to one shared window size for all Claude cards on that collector. |
| Tokens out | Claude sums `output_tokens` across eligible assistant messages in the joined session. Codex takes `output_tokens` from the last valid cumulative `info.total_token_usage`. |
| Cache read | Claude sums `cache_read_input_tokens` across eligible assistant messages in the session. Codex reads `cached_input_tokens` from its last valid cumulative usage. |
| Est. cost | USD estimate from the collector’s optional price table. Claude sums priced usage by recorded model. Codex prices cumulative usage using its latest model and subtracts cached tokens from the regular input bucket. |
| Turns | Claude counts API calls with valid usage after message-ID deduplication, including subagent calls. Codex counts user turns from `user_message` events. |
| Today, this month, and seven-day bars | The server sums recorded UTC dates by provider and machine. Claude contributes input, cache reads, cache creation, and output for main and subagent calls, deduplicated across resumed or forked sessions. Codex contributes increases in its cumulative total. The chart scales each provider’s seven days to its own highest daily value. |
| Daily and monthly budget bars | Overall and Claude divide observed tokens for the UTC period by the corresponding configured token budget. A bar requires both usage and a positive budget. |
| Codex 5-hour and weekly limits | Codex logs supply `used_percent` and optional `resets_at`. The deck shows the highest current observation per window across fresh machines. |
| Claude 5-hour and weekly limits | The optional Claude Code status line supplies `used_percentage` and optional `resets_at` from its input. These limits appear alongside any configured Claude token budgets. |

## Sources

| Source | What it contributes |
| --- | --- |
| Herdr | Claude and Codex cards and their live pane states. |
| Claude Code transcripts | Session usage and UTC daily totals for Claude. |
| Codex rollouts | Session usage, UTC daily totals, and Codex limits. |
| Claude status line | Optional Claude quota observations. |
| OpenBot SQLite | Separate OpenBot cards, usage-based activity states, and token totals. Non-Claude OpenBot usage contributes to the overall widget. |

OpenBot support uses an internal, undocumented database format. Upgrade the server before enabling OpenBot reporting so it can accept the `other` ledger provider. See the [OpenBot source reference](docs/sources.md#openbot) for the queries, deduplication, and compatibility limits.

## Configuration

Set environment variables directly or load `.env` from your shell. The binary does not read dotenv files itself. Boolean settings accept `true` or `1` to enable them.

| Variable | Mode | Default | Purpose |
| --- | --- | --- | --- |
| `BOT_DECK_INGEST_TOKEN` | Both | Required for live HTTP | Shared bearer token, up to 256 printable ASCII bytes without spaces. |
| `BOT_DECK_BIND` | Serve | `127.0.0.1:8787` | Listen address. The container binds all its interfaces on port 8787. |
| `BOT_DECK_DATA_DIR` | Serve | `./data` | Directory containing `daily.json` and `looks.json`. The container uses `/data`. |
| `BOT_DECK_STALE_SECS` | Serve, Collect | `20` | Seconds without a successful discovery snapshot before agents look stale. The collector also keeps a failed discovery source’s last cards this long. |
| `BOT_DECK_DROP_SECS` | Serve | `120` | Seconds without discovery before agents disappear. Must exceed the stale threshold. |
| `BOT_DECK_OVERALL_DAILY_BUDGET` | Serve | Unset | Overall daily token budget. |
| `BOT_DECK_OVERALL_MONTHLY_BUDGET` | Serve | Unset | Overall monthly token budget. |
| `BOT_DECK_CLAUDE_DAILY_BUDGET` | Serve | Unset | Claude daily token budget. |
| `BOT_DECK_CLAUDE_MONTHLY_BUDGET` | Serve | Unset | Claude monthly token budget. |
| `BOT_DECK_SERVER_URL` | Collect | Required for delivery | HTTP(S) base URL. |
| `BOT_DECK_MACHINE` | Collect | Required for delivery | Unique alias of up to 80 letters, digits, hyphens or underscores. `local` is reserved for dry runs. |
| `BOT_DECK_INTERVAL_SECS` | Collect | `5` | Seconds between collection cycles, with a minimum of one. |
| `BOT_DECK_ENABLE_HERDR` | Collect | `true` | Enable pane discovery through Herdr. |
| `BOT_DECK_ENABLE_CLAUDE` | Collect | `true` | Read Claude Code usage and context. |
| `BOT_DECK_ENABLE_CLAUDE_LIMITS` | Collect | `true` | Read Claude quota observations from the local status-line cache when present. |
| `BOT_DECK_ENABLE_CODEX` | Collect | `true` | Read Codex usage, context, and quotas. |
| `BOT_DECK_ENABLE_OPENBOT` | Collect | `true` | Discover OpenBot agents when the database exists. |
| `BOT_DECK_OPENBOT_DB` | Collect | `~/Library/Application Support/OpenBot/openbot.db` | OpenBot SQLite database path. |
| `BOT_DECK_SQLITE_BIN` | Collect | `sqlite3` | SQLite CLI executable name or path. |
| `BOT_DECK_OPENBOT_ACTIVE_SECS` | Collect | `90` | Most recent activity must be younger than this many seconds for an OpenBot card to show working. |
| `BOT_DECK_HERDR_BIN` | Collect | `herdr` | Executable name on PATH or explicit executable path. |
| `BOT_DECK_CLAUDE_DIR` | Collect | `~/.claude/projects` | Claude transcript root. |
| `BOT_DECK_CODEX_DIR` | Collect | `~/.codex/sessions` | Codex session root. |
| `BOT_DECK_CODEX_MATCH_MAX_AGE_SECS` | Collect | `5356800` (62 days) | Maximum rollout age by file modification time. |
| `BOT_DECK_STATE_DIR` | Collect, statusline | OS cache directory | Stores local pane history and Claude quota observations. See [state directory](docs/collector.md#collector-state-directory). |
| `BOT_DECK_CLAUDE_CONTEXT_WINDOW` | Collect | Unset | One positive window size in tokens for all Claude cards on the collector. |
| `BOT_DECK_SHARE_NAMES` | Collect | `false` | Set to `true` to share custom pane or agent names. |
| `BOT_DECK_SHARE_PROMPTS` | Collect | `false` | Share truncated last prompts with dashboard viewers. |
| `BOT_DECK_SHARE_TITLES` | Collect | `false` | Share truncated terminal titles and Claude AI titles. |
| `BOT_DECK_PRICES_JSON` | Collect | Unset | USD per million tokens by model. See the [price table format](docs/collector.md#price-table). |

An unset or zero budget hides its progress bar. Quota bars use the provider’s reported percentages. The five-hour reset shows time remaining and the weekly reset shows the weekday and time in the viewer’s local time zone. Blank figures indicate unavailable data.

## Claude usage limits

Claude Code transcripts lack subscription quotas. To share them with bot-deck, configure the Claude Code status line on the agent machine. Update the server before enabling Claude quota reporting on collectors so the server accepts both providers in one snapshot.

```json
{"statusLine": {"type": "command", "command": "/path/to/bot-deck statusline"}}
```

Keep an existing status line by wrapping its command. The wrapper forwards the original input and displays the existing command’s output. It waits up to `--wrap-timeout-ms` (default 5000). If the command fails, times out, prints more than 64 KiB, or the input exceeds 1 MiB, bot-deck prints only its generic one-line status instead, so a slow wrapped line is replaced rather than cut; raise the timeout if yours is slow.

```json
{"statusLine": {"type": "command", "command": "/path/to/bot-deck statusline --wrap '/path/to/existing-statusline'"}}
```

The cache updates only while a Claude Code session is open and rendering its status line with quota data. Use the same `BOT_DECK_STATE_DIR` for the status line and collector if overriding the default. The cache stores only quota numbers and their observation time. Claude quota observations leave the machine through the collector once the hook is enabled. [Official Claude Code status-line documentation](https://code.claude.com/docs/en/statusline)

## Agent states

Cards sort by working, blocked, idle, done, unknown, then stale, with ties ordered by machine and name.

| State | What you see |
| --- | --- |
| Working | Orange card border and `>_` tag. Robots type and hop during recent activity, then think. |
| Blocked | Scrolling hazard stripes and a shaking sprite with blinking eyes and a `!` tag. The agent is waiting for you. |
| Idle or done | Sleeping robot with cycling z's. A robot cheers briefly after finishing work. |
| Unknown | Dimmed card with a resting sprite. |
| Stale | Dimmed card with error eyes after missed reports. It disappears at the drop threshold. |

Each agent has a saved body color, shape, headgear, and detail. Looks follow the running agent through display-name changes and session clears. A new occupant in the same Herdr pane gets its own look. New robots use combinations that have yet to appear until all 7,680 have been used. Open an agent and press **random** to draw another look for all viewers. A red battery indicator appears at 85% context use or higher. Demo redraws last until the demo server restarts.

System reduced-motion settings stop all sprite and card animations. On a phone, tap a card for a full-screen detail view.

## Security model

| Boundary | Behavior |
| --- | --- |
| Who can read | Anyone who can reach the dashboard or its read endpoints. Keep the backend private and enforce viewer authentication at the proxy if needed. |
| Who can write | Whoever holds the shared live ingest token can replace any machine’s live snapshot, submit totals under any alias, and lower stored daily totals through a recount. Anyone who can reach the dashboard can redraw a robot using `POST /api/look` with `X-Bot-Deck: 1`. Demo mode rejects ingestion and keeps redraws in memory. |
| What leaves the machine by default | The configured machine alias, a hashed agent identifier, a neutral provider-and-card-ID label, eligible project basename, status, model and available usage, local price estimates, UTC daily totals, and Codex quota observations. The collector suppresses the project basename for the home directory and its ancestors. If `HOME` is unavailable, it omits project basenames and uses neutral names even if custom name sharing is enabled. Full working directories, raw transcript files, and session IDs stay on the collector. |
| What is opt-in | Custom pane names, last prompts, and terminal or Claude AI titles each have an opt-in. Shared text can contain sensitive content, including paths pasted into it. |
| What the server stores | Live cards and quotas stay in memory. Per-machine daily token totals are saved to `daily.json`. The server saves robot looks to `looks.json` under each machine alias and collector agent ID hash. Display names are used to seed draws. |

The OpenBot adapter reads selected agent metadata, session identifiers for local deduplication, and usage and activity summaries through read-only SQLite. It reads custom names and titles only when their sharing switches are enabled. It does not extract previews or descriptions from agent metadata, and it never queries OpenBot memories, messages, or wait records. Raw identifiers and database paths stay local. See [private deployment](docs/deployment.md) and the [security policy](SECURITY.md).

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Totals appear but there are no cards | Discovery comes from Herdr. Check that it has supported panes and that the collector runs as the user who can reach its socket. Run a local dry run and check whether `agents` is null, empty, or populated. |
| Cards are stale | Check collector delivery and Herdr discovery separately. A collector can still send totals when discovery fails. Allow enough time for a collection cycle, including source reads and network time, before the stale threshold. |
| Ingest returns 401 | Check that collector and server use the same token, that the destination is the live server, and that the proxy forwards the bearer header on the ingest route. |
| A context bar is missing | A bar needs both a current token count and a positive window size. Claude can show a count only. Set `BOT_DECK_CLAUDE_CONTEXT_WINDOW` if you know the limit. For Codex, check that a matching rollout contains per-call usage and a window. |
| Totals or dates look wrong | Use UTC to compare dates and check that each collector has a unique machine alias. Keep logs throughout the period and use local counters as usage indicators. Provider billing may use different attribution and rates. |
| Herdr works in a terminal but fails in a user service | Set `BOT_DECK_HERDR_BIN` to the full executable path and give the service the relevant Herdr socket environment. See [collector setup](docs/collector.md). |

## FAQ

**Why are there token totals but no cards?** Cards come from Herdr and OpenBot discovery. Run the collector as the user with access to the running Herdr socket or the OpenBot database. Log adapters can report usage independently.

**Why is Claude’s context bar missing?** Claude logs report the current token count but may omit the context limit. Bot-deck shows the count and needs a reported limit to draw a percentage.

**Do the figures match provider billing?** Token widgets count locally logged usage, including cache activity, and the optional cost estimate uses your configured prices. Codex quota bars use the percentages supplied by Codex.

**Can I run multiple collectors?** Use a unique machine alias per host and one collector per alias. A snapshot replaces discovery for that alias. Sharing an alias can undercount usage because reports under that alias merge into the same ledger partition. An explicit recount can replace eligible days for that alias.

**What can I change from the dashboard?** The **random** button changes the selected robot’s appearance for all viewers.

## Contributing

Run the repository checks before opening a change.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
node --test tests/ui.test.mjs
```

Use synthetic fixtures only. Keep local tokens, transcripts, machine names, and personal paths out of source, demos, docs, and screenshots. See [contributing](CONTRIBUTING.md) and [writing a source](docs/sources.md#writing-a-new-source).

## Roadmap

- Track OpenBot schema changes and add support for further discovery adapters.
- Add gap and freshness indicators for usage and quotas.
- Explore durable source cursors for very large active transcripts.

[Architecture](docs/architecture.md) · [Sources](docs/sources.md) · [Deployment](docs/deployment.md) · [Collector setup](docs/collector.md) · [MIT license](LICENSE)
