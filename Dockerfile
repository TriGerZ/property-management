FROM rust:1.101.0-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock build.rs ./
# Build dependencies against placeholder sources so this layer survives source changes.
RUN mkdir src && echo 'fn main() {}' > src/main.rs && touch src/lib.rs && cargo build --locked --release --bin property-management
COPY src ./src
COPY templates ./templates
COPY static ./static
COPY migrations ./migrations
# Cargo compares modification times, and copied sources can be older than the placeholder build.
RUN touch src/main.rs src/lib.rs && cargo build --locked --release

FROM debian:bookworm-slim
RUN groupadd --system app && useradd --system --gid app --no-create-home --shell /usr/sbin/nologin app && apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/property-management /usr/local/bin/property-management
USER app
ENV BIND_ADDR=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/property-management"]
