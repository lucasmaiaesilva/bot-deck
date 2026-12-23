# HTTP API

The native server exposes HTTP on the configured bind address. For remote access use private networking or HTTPS at a reverse proxy. The [architecture guide](architecture.md) documents the exact JSON fields and full example objects.

## Routes

| Method and path | Success | Access |
| --- | --- | --- |
| `GET /`, `HEAD /` | `200`, embedded HTML dashboard | Anyone who can reach the server. |
| `GET /app.css`, `HEAD /app.css` | `200`, embedded CSS | Same as the dashboard. |
| `GET /app.js`, `HEAD /app.js` | `200`, embedded JavaScript | Same as the dashboard. |
| `GET /bots.js`, `HEAD /bots.js` | `200`, embedded robot drawings | Same as the dashboard. |
| `GET /healthz`, `HEAD /healthz` | `200`, plain-text `ok` with a newline | Checks the HTTP server. Collector activity is independent. |
| `GET /api/state` | `200`, JSON object with `demo`, compact `agents`, `widgets`, and `rates` | Same as the dashboard. |
| `GET /api/agent?machine=…&id=…` | `200`, full agent object with machine alias, look, and act | Same as the dashboard. Returns `404` for a missing or dropped agent. |
| `POST /api/look?machine=…&id=…` | `200`, JSON object with the new `look` | Requires `X-Bot-Deck: 1`. Returns `403` without it and `404` for a missing or dropped agent. Works in demo. |
| `POST /api/ingest` | `204`, empty body | Live server with a valid shared bearer token. |

HEAD returns the corresponding GET headers with an empty body. The server does not advertise cross-origin access. It sends no-store and content security headers. Unknown routes and unsupported method/path combinations return `404`.

## Robot looks

State cards and agent detail include `look`, an integer from 0 through 7679, and `act`, the server-selected animation state. Redraws use the same machine and ID query parameters as the detail route. The response returns the new look as `{"look":123}`. The server requires the custom header and does not grant CORS preflights. Live looks are persisted in `looks.json` by machine alias and collector agent ID hash. A name change keeps the current look. Draws reserve hidden and earlier looks until the 7,680 combinations are exhausted. Demo redraws stay in memory. See the [list of acts](design/DESIGN.md#states-and-acts).

## Ingestion

Send a JSON object as the body and include one `Authorization: Bearer <token>` header. The scheme name is case-insensitive. The token itself is case-sensitive and must match the server’s configured value. Use a nonempty printable ASCII token of at most 256 bytes without spaces. The server compares the token in constant time.

A valid machine alias has 1–80 ASCII letters, digits, hyphens, or underscores. Agent IDs must be nonempty and unique within the snapshot. Use an empty array to clear current cards. Use null to leave earlier discovery in place until it ages out. Daily values are observations keyed by UTC date. Daily observations normally merge by maximum. To request a replacement, include both `full_recount` (a list of providers) and `recount_days` (1–63 UTC dates including today). The server replaces only submitted positive counts inside that window for the listed providers. Zero values and entries outside the window merge by maximum. A `full_recount` marker without `recount_days` also merges by maximum. An omitted date does not clear its stored total. Keep a distinct alias for each machine. The shared token grants permission to submit for any valid alias. A snapshot permits up to 200 agents, four rate observations (up to two per provider), and 63 date entries per provider. The server allows 32 machine aliases across live state and retained nonempty ledger entries. Agent IDs are capped at 128 characters, name/project/model at 120, and doing/prompt at 240.

| Status | Meaning |
| --- | --- |
| `204 No Content` | Accepted. Usage is merged and discovery updated according to the snapshot fields. |
| `400 Bad Request` | Body read failure, invalid JSON, incompatible field types, invalid identity, or a snapshot exceeding a field, count, or machine limit. |
| `401 Unauthorized` | Missing, incorrect, or duplicate authorization header. |
| `405 Method Not Allowed` | Ingestion attempted on a demo server. |
| `413 Payload Too Large` | Body exceeds 1 MiB. |
| `500 Internal Server Error` | A read response could not be encoded. |

An accepted ingest returns 204 even if a disk write fails. State remains available from memory and the server retries persisting it on a later ingest. A retry with the same daily values does not increase the totals twice. Discovery clocks use server receive time. The API has no cursor, pagination, or event stream. See [state lifecycle and retention](architecture.md#state-lifecycle).

## Quota observations

Each rate has `provider` (`claude` or `codex`), `window_minutes` (300 or 10,080), `used_percent`, and optional `resets_at` in Unix seconds. Incoming observations without `provider` are treated as Codex for legacy collectors. Responses always include the provider field.

```json
{"provider":"claude","window_minutes":300,"used_percent":24.5,"resets_at":1768474800}
```

`GET /api/state` returns the highest valid usage observation from fresh machines for each provider and window separately. A passed reset time excludes the observation. When the reset is unknown, the response uses null and the browser shows no reset label.

## curl examples

Check the local server and read a snapshot:

```sh
curl -fsS http://localhost:8787/healthz
curl -fsS http://localhost:8787/api/state
```

On a live demo-free test instance, use a disposable alias and replace the placeholder token with the token configured for that instance:

```sh
curl -i http://localhost:8787/api/ingest \
  -H 'Authorization: Bearer REPLACE_WITH_INGEST_TOKEN' \
  -H 'Content-Type: application/json' \
  --data-binary '{"machine":"example-check","agents":[],"daily":{},"rates":[]}'
```

Expect `204`. The request clears only the disposable alias’s live discovery. For a full fictional payload, see the [snapshot schema](architecture.md#snapshot-schema).
