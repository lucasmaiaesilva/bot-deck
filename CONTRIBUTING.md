# Contributing

Use the demo to learn the interface and read the [architecture](docs/architecture.md) before changing the wire format. A focused issue or pull request should describe the expected behavior, a minimal synthetic example, and the checks you ran.

## Local checks

Use Rust 1.95 or newer and run these commands from the repository root:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
node --test tests/ui.test.mjs
docker build -t bot-deck:check .
```

The HTTP tests use temporary loopback listeners. If making a UI change, check desktop and phone widths, keyboard navigation, reduced motion, and that polling does not restart unchanged sprites. Capture screenshots from `serve --demo` using fictional data.

## Fixtures and changes

- Use synthetic fixtures only. Never submit local transcripts, prompt text, live snapshots, credentials, private paths, real machine names, or identifying screenshots.
- Keep tests close to the parser, merge rule, or HTTP boundary they exercise. Include malformed or missing data where a source can produce it.
- Document changes to the protocol and configuration alongside the code. Keep the README table and `.env.example` in sync.
- Keep the original sprite and preserve text-safe rendering. Review the [source adapter guide](docs/sources.md#writing-a-new-source) for the current trait and registration pattern.
- For a security issue, follow the private reporting instructions in [SECURITY.md](SECURITY.md).
