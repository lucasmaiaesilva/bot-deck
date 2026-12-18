# Source formats and adapters

Each collector runs its enabled sources independently. A failed adapter logs its source name and the remaining adapters continue. The examples below are synthetic and show the fields read by bot-deck. Additional fields in the real formats are ignored.

## Herdr

Herdr is a terminal workspace for running and monitoring coding agents. [Herdr](https://herdr.dev)

**Transport** · The collector runs `herdr api snapshot` using `BOT_DECK_HERDR_BIN`. It reads at most 4 MiB from stdout and gives the command approximately four seconds to complete.

| Field | How bot-deck uses it |
| --- | --- |
| `result.snapshot.agents` | Required array of discovered panes. Workspace entries elsewhere in the payload are ignored. |
| `agent` | Required provider, `claude` or `codex`. Unsupported entries are skipped. |
| `agent_status` | Maps known states directly. Missing and unrecognized strings become `unknown`. `blocked` means the agent is waiting for the human. |
| `cwd` | Required working directory for the project basename and the Codex join. The collector suppresses the basename for the home directory, its ancestors, and the filesystem root. |
| `workspace_id`, `pane_id` | Required identifiers hashed as an ordered JSON pair with stable FNV-1a to form the card ID. |
| `name` | Optional custom pane or agent name, shared only with `BOT_DECK_SHARE_NAMES=true` and a usable `HOME`. Otherwise the display uses a neutral provider-and-card-ID label. |
| `agent_session.value` | Optional Claude or Codex session ID used locally for the join. |
| `terminal_title_stripped` | Optional display text used when title sharing is enabled. |

```json
{"result":{"snapshot":{"agents":[{"agent":"claude","name":"Fern","agent_status":"blocked","cwd":"/example/work/sample-app","workspace_id":"work-1","pane_id":"pane-1","agent_session":{"value":"session-a"},"terminal_title_stripped":"Review tests"},{"agent":"codex","cwd":"/example/work/sample-app","workspace_id":"work-1","pane_id":"pane-2"}],"workspaces":[{"workspace_id":"work-1","label":"Sample workspace"}]}}}
```

**Failure and privacy** · A command failure, timeout, or malformed envelope leaves discovery null and existing cards age. An invalid entry inside a valid array is skipped. The collector sends a hashed card ID and project basename. A pane name can still identify the project or user if it was named that way. Raw pane and session identifiers and working directories stay on the collector. Titles are opt-in.

## Claude Code

**Files** · `~/.claude/projects/<project-slug>/<session-id>.jsonl` and JSONL descendants within `<project-slug>/<session-id>/subagents/`. Override the root with `BOT_DECK_CLAUDE_DIR`. Discovery searches up to eight directory levels below the root.

| Record or field | How bot-deck uses it |
| --- | --- |
| `sessionId` | The parent ID comes from the main log filename or the directory above `subagents`. Line-level IDs inside those files do not change the parent. |
| `type: assistant`, `timestamp` | A valid assistant usage record contributes to the UTC date derived from its RFC 3339 timestamp. The latest eligible main-log timestamp determines context and model. Records marked `isSidechain: true` and files below `subagents` contribute usage only. |
| `message.id`, `message.model` | For session figures a repeated ID counts once per parent, including its subagent files. For daily totals it counts once across the whole Claude source. The highest output count wins, with the earliest valid timestamp breaking output ties. The model selects the optional pricing entry. |
| `message.usage.input_tokens`, `output_tokens` | Required for a valid usage record. |
| `message.usage.cache_read_input_tokens`, `cache_creation_input_tokens` | Default to zero when omitted. The parser also recognizes `cached_input_tokens` for cache reads. |
| `type: last-prompt`, `lastPrompt` | Last available prompt in file order when prompt sharing is enabled. |
| `type: ai-title`, `aiTitle` | Optional title used as a fallback if title sharing is enabled and the pane has no usable terminal title. |

```jsonl
{"type":"assistant","timestamp":"2026-01-15T08:30:00Z","sessionId":"session-a","message":{"id":"message-a","model":"fictional-claude","usage":{"input_tokens":900,"cache_creation_input_tokens":100,"cache_read_input_tokens":3000,"output_tokens":200}}}
{"type":"last-prompt","sessionId":"session-a","lastPrompt":"Add a test for an empty sample."}
{"type":"ai-title","sessionId":"session-a","aiTitle":"Test the parser"}
```

The example contributes 4,200 daily tokens and 4,000 context tokens. Tokens out and cache reads add across valid assistant messages. Each counted assistant usage record also contributes one API call to the turns figure. Subagent calls add to the parent’s session and daily counts. Set `BOT_DECK_CLAUDE_CONTEXT_WINDOW` to one known positive window size for all Claude cards on that collector. A missing or invalid timestamp excludes that record from daily attribution even if its usage can enrich a card.

**Join, failure, and privacy** · The collector matches `agent_session.value` to the Claude session ID. A missing match leaves the card without session metrics. Broken JSON lines, unusable usage records, and unknown types are skipped. An unavailable root affects only the Claude adapter. Session IDs and transcript content stay local by default. The selected prompt and AI title can leave the machine when their respective sharing flags are enabled.

## Codex

**Files** · `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`, overridable with `BOT_DECK_CODEX_DIR`.

| Record or field | How bot-deck uses it |
| --- | --- |
| `type: session_meta` | Reads `payload.id` (or `payload.session_id`), `payload.cwd`, optional `payload.context_window`, and the payload or outer timestamp for session start. |
| `type: turn_context` | Reads available `payload.model` and `payload.context_window`. |
| `type: event_msg`, `payload.type: user_message` | Counts one turn and reads `payload.message` if prompt sharing is enabled. |
| `type: event_msg`, `payload.type: token_count` | Reads the top-level `timestamp` for UTC attribution and rate recency. |
| `payload.info.total_token_usage` | Reads `input_tokens`, `output_tokens`, optional `cached_input_tokens` (also accepts `cache_read_input_tokens`), optional `cache_creation_input_tokens`, and `total_tokens`. Requires input and output counts for a valid cumulative usage object. |
| `payload.info.last_token_usage.input_tokens` | Most recent available per-call input count, used for context. |
| `payload.info.model_context_window` | Updates the available context limit. |
| `payload.rate_limits.primary`, `secondary` | Each present observation contains `used_percent`, `window_minutes`, and optional `resets_at` in Unix seconds. |

```jsonl
{"type":"session_meta","payload":{"id":"session-b","cwd":"/example/work/sample-app","context_window":64000}}
{"type":"turn_context","payload":{"model":"fictional-codex","context_window":64000}}
{"type":"event_msg","payload":{"type":"user_message","message":"Check the sample configuration."}}
{"type":"event_msg","timestamp":"2026-01-15T08:32:00Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":16000,"cached_input_tokens":12000,"output_tokens":500,"total_tokens":16500},"last_token_usage":{"input_tokens":16000},"model_context_window":64000},"rate_limits":{"primary":{"used_percent":25.5,"window_minutes":300,"resets_at":null},"secondary":{"used_percent":11,"window_minutes":10080,"resets_at":null}}}}
```

Daily usage comes from increases in the cumulative total, using input plus output if the total is absent. Cached input is already included in input. Repeated or decreasing totals add zero; a delta is attributed to the UTC date of the event reporting it. The card uses the last valid cumulative output and cache counts; in this example the context meter is 16,000 of 64,000, or 25%. Rates can be parsed independently of token usage. The collector sends the latest available rate observation set, and the server recognizes five-hour and weekly windows by their duration. If a reset time is missing, the observation expires after its reported window, measured from its event timestamp.

**Join, failure, and privacy** · A Herdr session ID takes priority. With no ID, the collector chooses the recent unclaimed rollout with the latest modification time in the same working directory. Rollouts must have been modified within `BOT_DECK_CODEX_MATCH_MAX_AGE_SECS` (62 days by default). For directory matches, the collector assigns the newest unclaimed rollout in deterministic pane-ID order. A pane already present at the first observation can match an older rollout. A pane first seen after a successful observation requires a recorded rollout start at or after the previous observation. The collector persists pane history across restarts. Every rollout can enrich at most one pane. A pane without a safe match retains its status and omits usage metrics. Malformed lines and unknown record types are skipped. Missing fields leave metrics unset or preserve an earlier valid observation. An unavailable root leaves the other adapters running. Working directories and session IDs stay local, while the last user-message text is opt-in.

## Shared log handling

The adapters refuse a symlinked source root and skip symlink files and directories. The file cutoff follows UTC ledger retention, with an extended file scan if Codex matching is configured to allow older rollouts. Each parsed file tracks a byte offset and consumes only new complete lines while it grows. An inode change, observed truncation, or same-size modification resets parser state. A rewrite in place that keeps the inode and grows beyond the previously observed length can be mistaken for an append. Restart the collector to rescan that file. A partial line is retried on the next append. A physical line over 1 MiB is discarded. Claude deduplicates parent/subagent usage for cards and performs a separate source-wide deduplication for daily totals. Where multiple Codex files share a known session ID, the newer file wins.

Custom pane and agent names are opt-in. Home-directory and ancestor paths never supply the project basename or a fallback name. With `HOME` unset, structured project labels are omitted and names stay neutral. The collector truncates opt-in prompts and titles to 240 characters, converts whitespace to spaces, and removes remaining control characters. Opt-in text can still contain paths or secrets supplied by its source.

## OpenBot stub

OpenBot is a supported origin for demo cards and API agent objects. There is currently no adapter, enable switch, or assumed external API. Herdr discovery skips OpenBot entries. Add support once the upstream format and authentication requirements are known.

## Writing a new source

1. Decide whether the adapter discovers panes or enriches sessions. Keep raw source inputs and full paths inside the collector.
2. Write a small parser and make unknown fields and unusable records recoverable. Return a source error for a failed read or invalid whole response.
3. Implement the current private `Source` trait beside the existing adapters in `src/collector.rs`. This skeleton compiles in that module. The example intentionally reads nothing and leaves the report alone.

   ```rust
   struct ExampleSource;

   impl Source for ExampleSource {
       fn name(&self) -> &'static str {
           "example"
       }

       fn read(&mut self, _report: &mut Report) -> Result<()> {
           Ok(())
       }
   }
   ```

4. In the same module, register the adapter in `run` alongside the other sources once it has a working parser:

   ```rust
   if config::flag("ENABLE_EXAMPLE", false) {
       sources.push(Box::new(ExampleSource));
   }
   ```

5. Populate only the relevant report fields. Preserve the distinction between unavailable discovery and a successful empty discovery. If a new provider needs protocol changes, update the shared models, server aggregation, and UI together.
6. Add the configuration flag to the README and example environment, cover the parser and join with synthetic fixtures, and inspect a local dry run for unintended disclosure.
