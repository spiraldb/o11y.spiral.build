#!/usr/bin/env bash
# Builds and smoke-tests the deployable linux/amd64 image pair for one commit. CI's image-test job
# and deploy.yml run it on a linux/amd64 runner.
#
#   deploy/container/build-images.sh SHA
#
# The backend's binaries compile here, with the runner's compiler cache; backend.Dockerfile then
# assembles them into the runtime image.
# O11Y_REUSED_BACKEND names a backend image to pair instead. The web image's public browser
# configuration comes from O11Y_APP_CLIENT_ID, O11Y_PLATFORM_AUTH_URL, O11Y_PUBLIC_ORIGIN
# and optional O11Y_APP_AUDIENCE; CI's smoke test uses placeholders.
#
# Prints `backend=IMAGE` and `web=IMAGE` on its last two lines.
set -euo pipefail
cd "$(dirname "$0")/../.."

sha=$1
if [[ ! "$sha" =~ ^[a-f0-9]{40}$ ]]; then
  echo "usage: $0 SHA (the full commit the images are built from)" >&2
  exit 2
fi
if [[ "$(uname -s)/$(uname -m)" != Linux/x86_64 ]]; then
  echo "The binaries must be built on linux/amd64; elsewhere, build backend.Dockerfile from source." >&2
  exit 1
fi

backend=${O11Y_REUSED_BACKEND:-}
if [[ -z "$backend" ]]; then
  binaries=$(mktemp -d)
  trap 'rm -rf "$binaries"' EXIT
  cargo build --locked --release -p o11y --bin o11y
  cp target/release/o11y "$binaries/o11y"
  (cd adapters/prometheus &&
    CGO_ENABLED=0 GOTOOLCHAIN=local go build -mod=readonly -trimpath -ldflags="-s -w" \
      -o "$binaries/o11y-prometheus" .)
  backend="o11y-backend:$sha"
  # `binaries` replaces the stage that would compile them.
  docker buildx build --load --platform linux/amd64 \
    --build-context "binaries=$binaries" \
    --label "org.opencontainers.image.revision=$sha" \
    -f deploy/container/backend.Dockerfile -t "$backend" .
  docker run --rm --network none --entrypoint /bin/sh "$backend" \
    -ec 'test ! -e /usr/local/bin/o11y-renew-collector-token'
else
  printf 'Reusing backend %s.\n' "$backend"
fi

web="o11y-web:$sha"
docker buildx build --load --platform linux/amd64 \
  --build-arg "VITE_SPIRAL_CLIENT_ID=${O11Y_APP_CLIENT_ID:-client_ci_smoke}" \
  --build-arg "VITE_SPIRAL_AUTH_URL=${O11Y_PLATFORM_AUTH_URL:-https://auth.spiraldb.com}" \
  --build-arg "VITE_O11Y_ORIGIN=${O11Y_PUBLIC_ORIGIN:-https://o11y.invalid}" \
  --build-arg "VITE_O11Y_APP_AUDIENCE=${O11Y_APP_AUDIENCE:-}" \
  --label "org.opencontainers.image.revision=$sha" \
  -f deploy/container/web.Dockerfile -t "$web" .

python3 deploy/container/smoke.py --backend "$backend" --web "$web"
printf 'backend=%s\nweb=%s\n' "$backend" "$web"
