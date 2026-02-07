FROM rust:1.75-bookworm AS builder

WORKDIR /app
COPY backend/Cargo.toml backend/Cargo.lock ./backend/
COPY backend/src ./backend/src
RUN cargo build --release --manifest-path backend/Cargo.toml

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=builder /app/backend/target/release/opportunity-finder-backend /app/opportunity-finder-backend
COPY config.json /app/config.json

EXPOSE 8080
CMD ["./opportunity-finder-backend", "--config", "/app/config.json"]
