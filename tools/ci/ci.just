# One recipe per ci.yml job: `just ci-<job>` runs what the job runs, locally too. Each job's
# results (JUnit) go to $RUNNER_TEMP in CI and target/ci locally. See docs/ci.md.

ci_out := env("RUNNER_TEMP", justfile_directory() / "target/ci")
# The nextest invocation rust-test builds and runs, under the one CI cargo profile.
nextest := "cargo nextest run --locked --workspace --cargo-profile ci --profile ci"

# Every check that compiles nothing, at once.
[group('ci')]
ci-lint:
    tools/ci/concurrently \
      rustfmt 'just fmt-rust --check' \
      python 'just lint-python' \
      go 'just lint-go' \
      shell 'just lint-shell' \
      workflows 'just lint-workflows' \
      scripts 'just test-scripts' \
      planner 'just ci-planner'

# Clippy under the CI profile and cargo deny, at once.
[group('ci')]
ci-rust-lint:
    tools/ci/concurrently \
      clippy 'just lint-rust --profile ci' \
      deny 'just lint-deps'

# Build the tests and reference evaluator, then run all tests including its qualification.
[group('ci')]
ci-rust-test step:
    #!/usr/bin/env bash
    set -euo pipefail
    target="${CARGO_TARGET_DIR:-target}"
    [[ "$target" == /* ]] || target="$PWD/$target"
    case "{{ step }}" in
      build)
        {{ nextest }} --no-run
        (cd adapters/prometheus && go build -mod=readonly -o "$target/o11y-prometheus" .)
        ;;
      run)
        mkdir -p "{{ ci_out }}/junit"
        status=0
        O11Y_TEST_PROMETHEUS_WORKER="$target/o11y-prometheus" \
          {{ nextest }} --run-ignored all || status=$?
        cp "$target/nextest/ci/junit.xml" "{{ ci_out }}/junit/nextest.xml" 2>/dev/null || true
        exit "$status"
        ;;
      *) echo "unknown step {{ step }}: expected build or run" >&2; exit 2 ;;
    esac

# The web app and generated client, with vitest's results as JUnit.
[group('ci')]
ci-web-test:
    npm ci --no-audit --no-fund
    tools/ci/concurrently \
      typecheck 'npm run typecheck' \
      test 'npx vitest run --reporter=default --reporter=junit --outputFile.junit="{{ ci_out }}/junit/vitest.xml"' \
      build 'npm run build'

# Build the deployable Worker and run it locally with fake OIDC and intake bindings.
[group('ci')]
ci-otlp-forwarder:
    #!/usr/bin/env bash
    set -euo pipefail
    cd workers/otlp-forwarder
    cargo fmt --check
    cargo test --locked
    cargo clippy --locked --all-targets -- -D warnings
    cargo clippy --locked --target wasm32-unknown-unknown -- -D warnings
    npm ci --no-audit --no-fund
    WRANGLER_SEND_METRICS=false npx --no-install wrangler deploy --dry-run
    node smoke.mjs

[group('ci')]
ci-go-test:
    just test-go

# One Docker qualification: `dependencies`, `collector-queue` or `collector-credentials`. Each
# cleans up only the resources its own run created.
[group('ci')]
ci-qualify part:
    #!/usr/bin/env bash
    set -euo pipefail
    state=$(mktemp)
    case "{{ part }}" in
      dependencies)
        trap 'if [[ -s "$state" ]]; then s=$(head -n 1 "$state"); uv run --script scripts/integration.py cleanup "$s" --execute; uv run --script scripts/integration.py status "$s"; fi' EXIT
        uv run --script scripts/integration.py up > "$state"
        uv run --script scripts/integration.py smoke "$(head -n 1 "$state")"
        ;;
      collector-queue)
        trap 'if [[ -s "$state" ]]; then s=$(head -n 1 "$state"); uv run --script scripts/collector_qualification.py cleanup "$s" --execute; uv run --script scripts/collector_qualification.py status "$s"; fi' EXIT
        uv run --script scripts/collector_qualification.py run > "$state"
        ;;
      collector-credentials)
        uv run --script scripts/collector_credential_qualification.py
        ;;
      *) echo "unknown part {{ part }}" >&2; exit 2 ;;
    esac

# The deployable image pair, built as deploy.yml builds it and smoke-tested; nothing is pushed.
[group('ci')]
ci-image-test:
    deploy/container/build-images.sh "$(git rev-parse HEAD)"
