# syntax=docker/dockerfile:1
FROM rust:1.95.0-trixie@sha256:f49565f188ee00bc2a18dd418183f2c5f23ef7d6e691890517ed341a598f67c3 AS collector-token-build
RUN apt-get update && apt-get install --no-install-recommends -y cmake pkg-config python3 \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
COPY rust-toolchain.toml ./
RUN channel="$(python3 -c 'import tomllib; print(tomllib.load(open("rust-toolchain.toml", "rb"))["toolchain"]["channel"])')" \
    && rustup toolchain install "$channel" --profile minimal --component rustfmt --component clippy
COPY Cargo.toml Cargo.lock ./
COPY toolchains/spiral-source.json toolchains/spiral-source.json
COPY crates crates
# A clean git archive, prepared explicitly; never the host .upstream symlink or native cache.
COPY --from=spiral-source / .upstream/spiraldb/
RUN python3 -c 'import json,pathlib; expected=json.load(open("toolchains/spiral-source.json"))["revision"]; actual=pathlib.Path(".upstream/spiraldb/o11y-source-revision").read_text().strip(); assert actual == expected, "Spiral context revision differs from pin"'
ENV CARGO_UNSTABLE_BINDEPS=true
RUN cargo build --locked --release -p o11y-ingest --example renew_collector_token

FROM collector-token-build AS build
RUN cargo build --locked --release -p o11y --bin o11y

FROM golang:1.27.3-trixie@sha256:af1bfc2614ebb1dbd31af514b78740fd678850e76498762b425ecee4c5c6ea80 AS prometheus-build
WORKDIR /build
ENV CGO_ENABLED=0 GOTOOLCHAIN=local
COPY adapters/prometheus/go.mod adapters/prometheus/go.sum ./
RUN go mod download
COPY adapters/prometheus/*.go ./
RUN go build -mod=readonly -trimpath -ldflags="-s -w" -o /o11y-prometheus . \
    && go version -m /o11y-prometheus

FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2 AS runtime-base
RUN apt-get update && apt-get install --no-install-recommends -y ca-certificates libgcc-s1 libstdc++6 \
    && rm -rf /var/lib/apt/lists/*

FROM runtime-base AS collector-token
COPY --from=collector-token-build /build/target/release/examples/renew_collector_token /usr/local/bin/o11y-renew-collector-token
USER 10001:10001
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/o11y-renew-collector-token"]

FROM runtime-base AS runtime
COPY --from=build /build/target/release/o11y /usr/local/bin/o11y
COPY --from=collector-token-build /build/target/release/examples/renew_collector_token /usr/local/bin/o11y-renew-collector-token
COPY --from=prometheus-build /o11y-prometheus /usr/local/bin/o11y-prometheus
USER 65532:65532
ENV O11Y_BIND=0.0.0.0:8080
EXPOSE 8080
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/o11y"]
