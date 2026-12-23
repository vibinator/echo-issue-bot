# Two steps: build the program, then put only the program in a small image.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends tesseract-ocr && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=build /src/target/release/echo-issue-bot /app/bin/echo-issue-bot
# Database and backups live in /app/data. The bot replaces its own program in /app/bin when it updates itself.
RUN useradd --uid 1000 bot && mkdir -p /app/data && chown -R bot /app
USER bot
ENV DB_PATH=/app/data/issues.db
VOLUME ["/app/data"]
CMD ["/app/bin/echo-issue-bot"]
