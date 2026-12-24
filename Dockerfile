FROM rust:1 AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src src
RUN cargo build --release --locked --bin lighter-wallet-tracker

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/lighter-wallet-tracker /usr/local/bin/
# All interfaces, IPv6 included: Railway's private network reaches the service over either.
CMD ["lighter-wallet-tracker", "[::]:8080"]
