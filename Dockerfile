FROM rust:1.101.0-slim-bookworm AS build
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends python3 && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock build.rs ./
# Build dependencies against placeholder sources so this layer survives source changes.
RUN mkdir src && echo 'fn main() {}' > src/main.rs && touch src/lib.rs && cargo build --locked --release --bin property-management
COPY src ./src
COPY templates ./templates
COPY static ./static
COPY migrations ./migrations
COPY fonts ./fonts
# Cargo compares modification times, and copied sources can be older than the placeholder build.
COPY LICENSE ./
COPY scripts/collect-licenses.py ./scripts/
RUN touch src/main.rs src/lib.rs && \
    cargo build --locked --release --bin property-management --message-format=json-render-diagnostics > /tmp/release-build.json && \
    python3 scripts/collect-licenses.py /tmp/release-build.json /app "$CARGO_HOME/registry/src" "$(rustc --print sysroot)" /tmp/licenses

FROM debian:bookworm-slim
RUN groupadd --system app && useradd --system --gid app --no-create-home --shell /usr/sbin/nologin app && apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/property-management /usr/local/bin/property-management
COPY --from=build /tmp/licenses /usr/share/doc/property-management
USER app
ENV BIND_ADDR=0.0.0.0:8080
EXPOSE 8080
# Readiness includes successful database access; Docker does not restart unhealthy containers.
HEALTHCHECK --interval=10s --timeout=3s --start-period=15s --retries=6 CMD ["curl", "--noproxy", "*", "--fail", "--silent", "--show-error", "--max-time", "2", "http://127.0.0.1:8080/readyz"]
ENTRYPOINT ["/usr/local/bin/property-management"]
