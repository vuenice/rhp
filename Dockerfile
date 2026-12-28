# syntax=docker/dockerfile:1

# =============================================================================
# Stage 1: Builder (Rust toolchain + C compiler for bundled SQLite & mimalloc)
# =============================================================================
FROM rust:1-bookworm AS builder

WORKDIR /app

COPY Cargo.toml Cargo.lock README.md ./
COPY src ./src
COPY crates ./crates

RUN cargo build --release --locked --bin rhp \
    && strip /app/target/release/rhp

# =============================================================================
# Stage 2: Minimal Runtime Image
# =============================================================================
FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --shell /bin/sh rhp \
    && mkdir -p /workspace \
    && chown rhp:rhp /workspace

COPY --from=builder /app/target/release/rhp /usr/local/bin/rhp

USER rhp
WORKDIR /workspace

ENTRYPOINT ["rhp"]
CMD ["--help"]
