# syntax=docker/dockerfile:1
FROM rust:1-bookworm AS builder

WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY data/sample/sample.geojson ./data/sample/sample.geojson

RUN cargo build --release --locked -p terrabound-server -p terrabound-cli -p terrabound-FGBbuilder

FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home terrabound

COPY --from=builder /app/target/release/terrabound-server /usr/local/bin/
COPY --from=builder /app/target/release/terrabound-cli /usr/local/bin/
COPY --from=builder /app/target/release/terrabound-FGBbuilder /usr/local/bin/
COPY --from=builder /app/data/sample /opt/terrabound/sample

USER terrabound
WORKDIR /opt/terrabound
EXPOSE 8080

ENTRYPOINT ["terrabound-server"]
CMD ["--host", "0.0.0.0", "--port", "8080", "--data", "/opt/terrabound/sample/sample.geojson"]
