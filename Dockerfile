FROM rust:1.95-bookworm AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
    && printf 'fn main() {}\n' > src/main.rs \
    && cargo build --locked --release \
    && cargo clean --release -p bot-deck
COPY src src
COPY ui ui
RUN cargo build --locked --release

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends wget \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -o 65532 -g 65532 -m 0700 /data
COPY --from=build /build/target/release/bot-deck /usr/local/bin/bot-deck
ENV BOT_DECK_BIND=0.0.0.0:8787 BOT_DECK_DATA_DIR=/data
USER 65532:65532
EXPOSE 8787
HEALTHCHECK --interval=30s --timeout=3s CMD wget -q -O /dev/null http://localhost:8787/healthz || exit 1
ENTRYPOINT ["bot-deck"]
CMD ["serve"]
