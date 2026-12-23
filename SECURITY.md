# Security policy

## Supported scope

Security reports are welcome for current bot-deck v1 code, its documented deployment configurations, and dependencies as used by the application. Relevant issues include ingestion authentication bypass, unsafe rendering of snapshot data, unintended collector data disclosure, and persistence handling that crosses the documented trust boundary.

The dashboard and state API are intentionally readable by clients that can reach them. Restrict access with a private network or a viewer-authenticated proxy. Dashboard viewers can redraw robot appearances. Live `looks.json` stores machine aliases, collector agent ID hashes, look numbers, and dates. Display names are used in memory to seed draws. The redraw endpoint requires the `X-Bot-Deck: 1` header and the server does not grant cross-origin preflights. The shared ingest token grants write access across machine aliases and can lower stored daily totals through a recount. See the [security model](README.md#security-model) and [deployment guide](docs/deployment.md).

## Report privately

Use **Report a vulnerability** under the repository’s **Security** tab if private vulnerability reporting is available. If it is unavailable, use a private contact channel identified on the repository owner’s GitHub profile. Use a public issue only to ask for a private contact route, keeping the issue free of technical details and sensitive material.

Include the affected version or revision, component, expected and observed behavior, and what access is required. Use a synthetic reproduction and omit tokens, transcript data, private addresses, and personal identifiers. Coordinate public disclosure with the maintainer once a fix or mitigation is available.

If an ingest token is exposed, [rotate it](docs/collector.md#rotate-the-ingest-token) on the server and every collector.
