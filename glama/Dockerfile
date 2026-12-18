# syntax=docker/dockerfile:1
# CrossPaste MCP server over stdio, for Glama's introspection checks.
#
# CrossPaste is a desktop clipboard manager; its built-in MCP server listens on
# 127.0.0.1:13130 (serving Streamable HTTP on `/mcp` and legacy SSE on `/`).
# This image builds the native Rust `crosspaste` binary from source, runs its
# headless daemon (no display or GTK needed), and bridges its MCP endpoint to
# stdio with supergateway so the container behaves like a plain stdio MCP server.
# Build from the repository root: docker build -f glama/Dockerfile .

FROM rust:1-bookworm AS builder

RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake pkg-config \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /src

# Copy only the workspace manifests, shared crates, and embedded icon assets needed to build `crosspaste`.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY assets/icons/app ./assets/icons/app
COPY apps/linux/Cargo.toml ./apps/linux/Cargo.toml
RUN mkdir -p apps/linux/src \
 && printf 'fn main() {}\n' > apps/linux/src/main.rs

RUN cargo build --release --locked -p crosspaste-cli --bin crosspaste \
 && strip /src/target/release/crosspaste

FROM node:22-bookworm-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*

RUN npm install -g supergateway@3.4.3

RUN useradd -m -u 1987 mcp

COPY --from=builder /src/target/release/crosspaste /opt/crosspaste/bin/crosspaste
COPY glama/entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod 755 /opt/crosspaste/bin/crosspaste /usr/local/bin/entrypoint.sh

USER mcp
WORKDIR /home/mcp
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
