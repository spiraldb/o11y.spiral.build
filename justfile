# The repository's verbs. `just` lists them; CI runs the `ci-*` recipes in tools/ci/ci.just, so
# every CI job runs locally with the same commands. Tools come from mise.toml (`mise install`).

set shell := ["bash", "-euo", "pipefail", "-c"]
set positional-arguments

import 'tools/ci/ci.just'

# The Python the script checks run, without the prototype's uv workspace.
py := "uv run --isolated --no-project"
python_dirs := "scripts deploy tools/ci"

# List the recipes.
default:
    @just --list

# Prepare the pinned Spiral source: `just spiral --source ~/git/spiraldb` or `just spiral --clone`.
spiral *args:
    python3 scripts/setup-spiral.py "$@"

# ---------------------------------------------------------------------------------------------
# Format

# Format Rust, Python and Go sources.
[group('fmt')]
fmt: fmt-rust fmt-python fmt-go

[group('fmt')]
fmt-rust *args:
    git ls-files -z '*.rs' | xargs -0 rustfmt --edition 2024 "$@"

[group('fmt')]
fmt-python *args:
    ruff format {{ python_dirs }} "$@"

[group('fmt')]
fmt-go:
    gofmt -w adapters/prometheus

# ---------------------------------------------------------------------------------------------
# Lint

# Every lint at once; CI's lint and rust-lint jobs together.
[group('lint')]
lint: ci-lint lint-rust lint-deps contracts-check

# Clippy with warnings denied, for every target: `just lint-rust` or `just lint-rust -p o11y`.
[group('lint')]
lint-rust *args:
    cargo clippy --locked --workspace --all-targets "$@" -- -D warnings

[group('lint')]
lint-python:
    ruff format --check {{ python_dirs }}
    ruff check {{ python_dirs }}

[group('lint')]
lint-go:
    test -z "$(gofmt -l adapters/prometheus)" || { gofmt -l adapters/prometheus; exit 1; }

# Shell scripts, except the historical prototype's under infra/.
[group('lint')]
lint-shell:
    git ls-files -z '*.sh' tools/ci/concurrently ':!:infra/' | xargs -0 shellcheck

# actionlint and zizmor's high-severity audits over every workflow and action.
[group('lint')]
lint-workflows:
    actionlint
    zizmor --offline --min-severity high .github

# Cargo licenses, bans, sources and advisories (deny.toml).
[group('lint')]
lint-deps:
    cargo deny --locked check

# Check the generated contract bindings against contracts/o11y.yaml.
[group('lint')]
contracts-check:
    python3 scripts/contracts.py --check

# Regenerate the contract bindings.
contracts:
    python3 scripts/contracts.py

# ---------------------------------------------------------------------------------------------
# Test

# Rust tests under nextest: `just test` or `just test -p o11y-state`.
[group('test')]
test *args:
    cargo nextest run --locked {{ if args == "" { "--workspace" } else { "" } }} "$@"

# The web app and generated client: typecheck, unit tests and the production build.
[group('test')]
test-web:
    npm run typecheck
    npm test
    npm run build

# The bootstrap, qualification and deploy helpers' unit tests.
[group('test')]
test-scripts:
    {{ py }} --with opentelemetry-proto==1.38.0 python -m unittest discover -s scripts -p 'test_*.py'
    {{ py }} python -m unittest discover -s deploy/container -p 'test_*.py'
    {{ py }} python -m unittest discover -s deploy/gcp -p 'test_*.py'

# The Prometheus reference evaluator's tests and vulnerability check.
[group('test')]
test-go:
    cd adapters/prometheus && go mod verify && go vet ./... && go test -race ./...
    cd adapters/prometheus && go run golang.org/x/vuln/cmd/govulncheck@v1.9.0 ./...
    cd collector && go mod verify && go vet ./... && go test -race ./...
    cd collector && go run golang.org/x/vuln/cmd/govulncheck@v1.9.0 ./...

# The planner's tests and its check that tools/ci/jobs.toml claims every file and matches ci.yml.
[group('test')]
ci-planner:
    python3 -m unittest discover -s tools/ci -p 'test_*.py'
    python3 tools/ci/planner.py check

# Which CI jobs a change against `base` would run: `just ci-plan` or `just ci-plan origin/develop`.
ci-plan base="origin/develop":
    python3 tools/ci/planner.py plan --base {{ base }}
