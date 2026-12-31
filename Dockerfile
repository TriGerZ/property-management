FROM rust:1.101.0-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock build.rs ./
# Cargo must discover the library and binary targets before fetching dependencies.
COPY src/main.rs src/lib.rs ./src/
RUN cargo fetch --locked
COPY src ./src
COPY templates ./templates
COPY static ./static
COPY migrations ./migrations
RUN --mount=type=cache,target=/app/target cargo build --locked --release && cp target/release/property-management /app/property-management

FROM debian:bookworm-slim
RUN groupadd --system app && useradd --system --gid app --no-create-home --shell /usr/sbin/nologin app && apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/property-management /usr/local/bin/property-management
USER app
ENV BIND_ADDR=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/property-management"]
