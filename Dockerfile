# syntax=docker/dockerfile:1.7
#
# Multi-stage production image. BuildKit is required for the cache mounts below;
# it is the default in current Docker releases. For a legacy builder, remove the
# `--mount=type=cache` flags (the build still works, just slower).
#
# Base image tags are intentionally readable. In a regulated environment, pin
# both images to an immutable `@sha256:...` digest and let Dependabot bump it.
# TODO: add digest pins when the release pipeline can verify them.

FROM rust:1.100.0-slim-bookworm AS builder

# hadolint ignore=DL3008
RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Copy the manifests first so dependency compilation is cached independently of
# application source changes.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./

# A throwaway entry point lets Cargo resolve and compile dependencies before the
# real sources are copied. `cargo build` is repeated below with the real source.
RUN mkdir -p src \
    && printf 'fn main() {}\n' >src/main.rs \
    && printf '// dependency cache warm-up\n' >src/lib.rs \
    && cargo build --locked --release --bin customer-hub

COPY src ./src
COPY migrations ./migrations

# Docker preserves build-context mtimes, which are often older than the stub
# compiled in the dependency-cache layer above. Refresh them so Cargo rebuilds
# the real binary instead of reusing `fn main() {}`.
RUN find src migrations -type f -exec touch {} +

# Cargo registry/git caches live outside the image layer. The target directory is
# deliberately not a cache mount because it must be copied into the runtime stage.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    cargo build --locked --release --bin customer-hub

FROM debian:bookworm-slim

# Keep the runtime free of compilers, package managers, curl, and shells beyond
# the Debian base. The healthcheck uses the application's own CLI.
RUN groupadd --system --gid 10001 app \
    && useradd --system --uid 10001 --gid app --create-home --home-dir /app app \
    && mkdir -p /data \
    && chown app:app /data

WORKDIR /app

COPY --from=builder /app/target/release/customer-hub /usr/local/bin/customer-hub
COPY static ./static

ENV HOST=0.0.0.0 \
    PORT=3000 \
    DATABASE_URL=sqlite:///data/customer-hub.db \
    STATIC_DIR=/app/static \
    LOG_FORMAT=json \
    RUST_LOG=customer_hub=info,tower_http=info \
    ALLOW_PUBLIC_BIND=1 \
    ALLOWED_HOSTS=localhost,127.0.0.1 \
    SHUTDOWN_TIMEOUT_SECS=8

# Numeric UID/GID keeps the process non-root even when the image is run by name.
USER 10001:10001
VOLUME ["/data"]
EXPOSE 3000
STOPSIGNAL SIGTERM

HEALTHCHECK --interval=30s --timeout=3s --start-period=30s --retries=3 \
    CMD ["customer-hub", "healthcheck"]

CMD ["customer-hub", "serve"]
