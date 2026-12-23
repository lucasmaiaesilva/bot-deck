# Architecture

bot-deck ships one Rust executable. Run `collect` as the local agent user on each reporting machine. Run `serve` on the machine that hosts the dashboard. Herdr is the terminal workspace that provides pane discovery. [Herdr](https://herdr.dev) The web assets are embedded using `include_str!` and served from the same origin as the API.

## Components

| Component | Responsibility |
| --- | --- |
| Collector | Runs independent adapters, matches discovered panes to local sessions, applies privacy settings, and sends an authenticated JSON snapshot. |
| Herdr adapter | Discovers agent panes and their current statuses. |
| Claude and Codex adapters | Read local JSONL records, compute session usage, and group token activity by UTC date. |
| Claude status-line hook | Receives status-line JSON on stdin and caches only supported quota numbers and their observation timestamp. The collector reads this cache through the separate `claude-limits` adapter. |
| Server | Authenticates ingestion, owns live state by machine alias, persists daily totals and robot looks, and serves the dashboard. |
| Browser | Polls every three seconds, renders cards and budgets, and keeps existing sprite elements when a snapshot changes. CSS applies state animations and reduced motion. |

## Data flow

1. Each enabled adapter reads its source. If Herdr fails, discovery is null and the log adapters can still contribute totals.
2. The collector joins by session ID when available. For Codex panes without a session ID, it can use one unclaimed, recent rollout from the same working directory. Codex matches also honor the occupant’s earliest possible start time when known. The collector sends the project basename when eligible and an agent ID computed with stable FNV-1a. Home paths and their ancestors omit the basename. Paths used for matching stay local.
3. The collector posts one snapshot with the shared bearer token. In dry-run mode it prints that JSON locally.
4. The server validates the request and merges per-machine daily totals. It updates live state, assigns robot looks, and attempts to persist changes.
5. The server ages discovery using monotonic time. A browser request reads compact cards, aggregates, and eligible rate windows. The browser requests full details for the selected card separately.
6. The browser uses text nodes for received labels and updates details and usage figures without replacing live sprites on each poll.

## Snapshot schema

The request object contains a machine alias, discovery, daily usage, and observed Claude and Codex rate windows.

| Field | Type and meaning |
| --- | --- |
| `machine` | 1–80 ASCII letters, digits, hyphens, or underscores. Selects the state and ledger partition. |
| `agents` | Array of agent objects, or null when discovery was unavailable. An empty array immediately clears discovery. |
| `daily` | Provider → UTC date (`YYYY-MM-DD`) → nonnegative integer token count. Live totals accept Claude, Codex, and `other` contributions. The latter appears only in the overall widget. |
| `full_recount` | Optional list of providers eligible for replacement when `recount_days` is present. Normal collector snapshots omit both fields. |
| `recount_days` | Optional count of UTC dates, including today, for which listed providers may replace totals. Accepts 1–63. See the recount rules below. |
| `rates` | Array of observations with `provider` (`claude` or `codex`), numeric `used_percent`, integer `window_minutes`, and optional `resets_at` in Unix seconds. Missing provider tags are treated as Codex on ingest. |

An agent needs `id`, `name`, `origin`, and `status`. Maximum lengths are 128 characters for IDs, 120 for name/project/model, and 240 for doing/prompt. IDs must be nonempty and unique within the snapshot. Origin is `claude`, `codex`, or `openbot`. Status is `working`, `idle`, `done`, `blocked`, `unknown`, or `stale`; unrecognized status strings become `unknown`. The server normally derives `stale`. Optional strings are `project`, `doing`, `prompt`, and `model`. Optional token and turn counts are `context`, `window`, `output`, `cache_read`, and `turns`. Optional `cost` is a USD number. Optional agent fields may be null or omitted on input.

Full fictional snapshot:

```json
{
  "machine": "dev-node",
  "agents": [
    {
      "id": "pane-example",
      "name": "Fern",
      "origin": "codex",
      "status": "blocked",
      "project": "sample-app",
      "doing": null,
      "prompt": null,
      "model": "fictional-model",
      "context": 16000,
      "window": 64000,
      "output": 500,
      "cache_read": 12000,
      "turns": 3,
      "cost": null
    }
  ],
  "daily": {
    "claude": {"2026-01-14": 3000, "2026-01-15": 4200},
    "codex": {"2026-01-15": 16500}
  },
  "rates": [
    {"provider": "codex", "used_percent": 25.5, "window_minutes": 300, "resets_at": null},
    {"provider": "codex", "used_percent": 11, "window_minutes": 10080, "resets_at": null}
  ]
}
```

## State response schema

`GET /api/state` returns `demo` (boolean), `agents` (compact cards), `widgets`, and `rates`. Each card contains `id`, `machine`, `name`, `origin`, `status`, `look`, and `act`. `context` and `window` are included when available. Request `GET /api/agent?machine=dev-node&id=pane-example` for the full agent object with its machine alias, current status, look, and act. Use `POST /api/look?machine=dev-node&id=pane-example` with `X-Bot-Deck: 1` to redraw it. The widget labels are `overall`, `claude`, and `codex`. Each widget has nullable token counts in `today` and `month`, a seven-element `week` array ending today, and nullable `daily_budget` and `monthly_budget`. Null means a measurement or budget is unavailable. An explicit zero token count is a measurement. Rates use the snapshot observation shape.

This fictional response assumes the snapshot above was ingested on January 15 UTC, the machine is fresh, and the overall daily budget is set to 100,000 tokens.

```json
{
  "demo": false,
  "agents": [
    {
      "id": "pane-example", "machine": "dev-node", "name": "Fern",
      "origin": "codex", "status": "blocked", "context": 16000, "window": 64000,
      "look": 1840, "act": "wait"
    }
  ],
  "widgets": [
    {
      "label": "overall", "today": 20700, "month": 23700,
      "week": [null, null, null, null, null, 3000, 20700],
      "daily_budget": 100000, "monthly_budget": null
    },
    {
      "label": "claude", "today": 4200, "month": 7200,
      "week": [null, null, null, null, null, 3000, 4200],
      "daily_budget": null, "monthly_budget": null
    },
    {
      "label": "codex", "today": 16500, "month": 16500,
      "week": [null, null, null, null, null, null, 16500],
      "daily_budget": null, "monthly_budget": null
    }
  ],
  "rates": [
    {"provider": "codex", "used_percent": 25.5, "window_minutes": 300, "resets_at": null},
    {"provider": "codex", "used_percent": 11, "window_minutes": 10080, "resets_at": null}
  ]
}
```

## State lifecycle

| Phase | Default timing | Result |
| --- | --- | --- |
| Fresh | Less than 20 seconds since successful discovery | Server exposes the status supplied by the collector. |
| Stale | At or after 20 seconds and before 120 seconds | Server reports `stale` and the browser dims the card. |
| Dropped | At or after 120 seconds | Server removes discovery. Daily totals remain in the ledger. |

A successful discovery array replaces the previous one and resets its clock. A null array leaves the discovery clock alone, even if the POST updates daily usage and rates. Quota freshness follows the last accepted snapshot, independently from discovery. Claude status-line observations expire after their window or at their reported reset, whichever comes first. Codex observations without a reset time expire after their reported window. The server ignores expired reset timestamps and keeps the largest valid percentage for each provider and supported window (300 or 10,080 minutes) across fresh machines. The browser updates relative reset labels on polling without replacing the widget when its data is unchanged.

## Persistence and idempotency

`BOT_DECK_DATA_DIR/daily.json` is a single object keyed by machine, then provider, then UTC date. It has no envelope or explicit version field.

```json
{
  "dev-node": {
    "claude": {"2026-01-14": 3000, "2026-01-15": 4200},
    "codex": {"2026-01-15": 16500}
  }
}
```

- The collector skips old log files and keeps parser state and byte offsets for retained files. An append reads from the last complete line. A detected replacement or truncation restarts parsing. For multiple Codex files with the same session ID, the more recently modified file wins.
- Claude deduplicates assistant calls per parent for card metrics and across the entire source for daily totals. Forked or resumed logs can carry the same message ID. For daily totals, the highest-output record wins and its timestamp assigns usage to one UTC day. Output ties favor the earliest valid timestamp. Only main-session records can set context and model. Codex computes positive deltas from a session’s cumulative high-water mark in file order.
- Ordinary snapshots merge by maximum for every machine, provider, and UTC date. This preserves existing totals as old transcripts are removed. A recount replaces a stored value only if the provider is listed in `full_recount`, the date is supplied and within the explicit `recount_days` window, and the count is positive. Other entries merge by maximum. A legacy `full_recount` marker without a window also merges by maximum. Retrying the same snapshot is idempotent. Reports are applied in arrival order, so run only one collector per alias.
- The ledger keeps UTC today and the previous 62 days, with pruning on ingestion and startup. Empty provider and machine entries are removed. Today and this month are derived at read time, so midnight does not wait for the next report to change the display period.
- The server writes a sibling temporary file, flushes and syncs it, and renames it over the old ledger. A failed write keeps the new live state and totals in memory, returns 204, logs once per failure streak, and retries on a later accepted ingest. A restart before a successful write loses any pending totals. Run a single writer per data directory.

### Robot look storage

`BOT_DECK_DATA_DIR/looks.json` stores pairs of a key and a value object. The key is `[machine_alias, agent_id]`, using the collector’s stable hash for the Herdr pane occupant or OpenBot agent ID. Herdr IDs incorporate workspace, pane, terminal, and foreground process group, with a first-seen timestamp when the process is unknown. Collector history preserves the ID for the same occupant, including a Herdr restart that resumes the same session. The value has `look`, `roll`, and the last `seen` UTC day. A display name seeds each draw in memory. Renames and restarts preserve the look when the machine alias and agent ID stay the same. A previous look replaced by a redraw is reserved with a null key.

The server starts with 64 seeded candidates and scores available looks against visible robots. If those attempts produce no zero-cost candidate, it searches every free combination for the lowest score. Hidden and previously redrawn looks remain reserved. At the 7,680-entry limit, a draw reuses the oldest hidden look, including earlier looks retired by redraws. Current visible looks stay reserved, including the selected robot’s current look during a redraw.

Both data files use the same atomic write routine. At load, the server discards out-of-range looks and keeps the first entry for each look. It starts with an empty look store if the file is unreadable or invalid. A failed write leaves the new look active in memory and is retried on a later ingest or redraw. Demo mode uses memory only. Activity history is also memory-only and is discarded when agents disappear. See the [act timing](design/DESIGN.md#states-and-acts).

### Correcting existing Claude totals

Upgrade the server and collector, then run a one-time recount using the original log roots and the same machine alias as regular collection.

```sh
bot-deck collect --recount --dry-run
bot-deck collect --recount
```

The default window covers today and the previous 13 UTC dates. The collector sends only recent positive counts for providers whose source scan completed. A date with no usage, a date outside the window, or a provider with an incomplete scan is omitted from the recount. Those stored values stay in the ledger. If you can verify that the logs for a different window are complete, use `--recount-days N`. Run the correction once after upgrading and leave scheduled collection in ordinary mode.

## Design decisions and limits

| Choice | Reason and trade-off |
| --- | --- |
| Collector push | The dashboard machine needs no per-machine file access or inbound connection to agent hosts. A missed report appears as stale discovery. |
| Synchronous `tiny_http` | A small request loop serializes state and disk updates. The application configures no read or idle connection timeouts. Enforce them at the reverse proxy. |
| Polling | Three-second requests keep the browser and deployment simple. Updates can lag a poll interval, and request volume grows with viewers. SSE would add long-lived connection handling. |
| UTC days | Machines in different time zones agree on day and month boundaries. Local midnight labels can differ from the deck’s UTC periods. |
| JSON ledger | Easy to back up and inspect, with no separate database. Live discovery and quota data disappear on restart, and a shared directory supports one writer. |

Ingest bodies are limited to 1 MiB. A snapshot can submit up to 200 agents, four rates (up to two per provider), and 63 dates per provider. The server allows up to 32 aliases across live state and the nonempty retained ledger. The shared token is limited to 256 printable ASCII bytes without spaces. The server has no built-in viewer accounts, TLS termination, per-machine authentication, or per-transcript billing ledger. The proxy and private network are part of the deployment boundary.

## Dependencies

| Crate | Purpose |
| --- | --- |
| `tiny_http` | Synchronous HTTP server. |
| `ureq`, `url` | Blocking HTTP(S) delivery with timeouts, plus destination validation. |
| `serde`, `serde_json` | Snapshots, ledger, and tolerant JSONL parsing. |
| `clap` | CLI commands and flags. |
| `chrono` | RFC 3339 timestamps and UTC calendar dates. |
| `subtle` | Constant-time comparison of bearer tokens. |
