# ---- build ----
# rust:1-bookworm tracks latest stable Rust on bookworm. Deps are built
# first (dummy crate) so unchanged dependencies stay cached across edits.
FROM rust:1-bookworm AS build
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends \
        pkg-config libssl-dev ca-certificates musl-tools \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add x86_64-unknown-linux-musl

# 1. Dependency layer: only Cargo manifests -> `cargo build` compiles and
#    caches all third-party crates. Rebuilt only when Cargo.toml/lock change.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src \
    && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --target x86_64-unknown-linux-musl \
    && rm -rf src

# 2. Real sources + embedded migrations -> final binary.
#    sqlx migrations are embedded at compile time (`sqlx::migrate!`) and
#    applied by the binary itself at startup, so no sqlx-cli step is needed
#    in the runtime image.
COPY src ./src
COPY migrations ./migrations
# COPY preserves source mtimes, which can predate the cached dep layer and
# make cargo skip the rebuild (leaving the dummy binary). Bump mtimes so
# cargo always recompiles the real crate here.
# Low parallel jobs: release codegen of this crate is memory-hungry and the
# box routinely runs many stacks side by side (OOM risk at default jobs).
ENV CARGO_BUILD_JOBS=2
RUN find src migrations Cargo.toml Cargo.lock -exec touch {} + \
    && cargo build --release --target x86_64-unknown-linux-musl \
    && ls -lh /app/target/x86_64-unknown-linux-musl/release/message-gateway-rs

# ---- run ----
# Alpine: small (~5MB base) with a real shell (ash) + apk, musl libc.
# TLS stays rustls (pure Rust, no OpenSSL) so the musl binary just works.
FROM alpine:3.21
RUN apk add --no-cache ca-certificates curl tzdata \
    && addgroup -S app && adduser -S -G app -h /app app \
    && mkdir -p /var/log/message-gateway && chown app:app /var/log/message-gateway
WORKDIR /app
COPY --from=build /app/target/x86_64-unknown-linux-musl/release/message-gateway-rs /app/message-gateway
# Migrations are already embedded in the binary; copied for inspection only.
COPY --from=build /app/migrations /app/migrations
USER app
EXPOSE 9191
ENV HOST=0.0.0.0 PORT=9191

LABEL org.opencontainers.image.title="message-gateway-rs" \
      org.opencontainers.image.description="Rust port of openMF message-gateway: REST API for sending SMS via multiple provider backends" \
      org.opencontainers.image.documentation="https://github.com/pwairuru/py-message-gateway#readme" \
      org.opencontainers.image.source="https://github.com/pwairuru/py-message-gateway"

# curl is installed above purely for this probe.
HEALTHCHECK --interval=30s --timeout=5s --retries=3 --start-period=20s \
    CMD curl -f http://localhost:${PORT:-9191}/health || exit 1

CMD ["/app/message-gateway"]
