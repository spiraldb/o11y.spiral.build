# syntax=docker/dockerfile:1
FROM rust:1.95.0-trixie@sha256:f49565f188ee00bc2a18dd418183f2c5f23ef7d6e691890517ed341a598f67c3 AS build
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
RUN cargo build --locked --release -p o11y --bin o11y

FROM golang:1.27.4-trixie@sha256:430985542100b871e108ccc00e8dcc5eef08ca14ee5825e98ebf563d8ffec4ee AS prometheus-build
WORKDIR /build
ENV CGO_ENABLED=0 GOTOOLCHAIN=local
COPY adapters/prometheus/go.mod adapters/prometheus/go.sum ./
RUN go mod download
COPY adapters/prometheus/*.go ./
RUN go build -mod=readonly -trimpath -ldflags="-s -w" -o /o11y-prometheus . \
    && go version -m /o11y-prometheus

# The two binaries the image ships. deploy/container/build-images.sh compiles them outside Docker
# with a compiler cache and replaces this stage with `--build-context binaries=DIR`, so neither
# build stage above runs. Built from this file alone, the stages above compile them.
FROM scratch AS binaries
COPY --from=build /build/target/release/o11y /o11y
COPY --from=prometheus-build /o11y-prometheus /o11y-prometheus

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS runtime
RUN apt-get update && apt-get install --no-install-recommends -y ca-certificates libgcc-s1 libstdc++6 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=binaries /o11y /usr/local/bin/o11y
COPY --from=binaries /o11y-prometheus /usr/local/bin/o11y-prometheus
USER 65532:65532
ENV O11Y_BIND=0.0.0.0:8080
EXPOSE 8080
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/o11y"]
