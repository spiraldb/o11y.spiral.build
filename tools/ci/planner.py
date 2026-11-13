#!/usr/bin/env python3
"""The CI planner: which ci.yml jobs a change needs, and which already passed.

    tools/ci/planner.py plan --github               # the `plan` job in ci.yml
    tools/ci/planner.py plan --base origin/develop  # dry run of HEAD
    tools/ci/planner.py check                       # jobs.toml claims every file; matches ci.yml

`plan` selects each job (or part of a job) whose inputs the change touches, keys it by the blob IDs
of every file it reads, and skips a selected job whose key already has a pass marker
(.github/actions/record-pass). It needs only python3 and Git objects. See tools/ci/README.md.
"""

from __future__ import annotations

import argparse
import base64
import concurrent.futures
import hashlib
import json
import os
import re
import subprocess
import sys
import tomllib
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable, Iterable
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CONFIG = "tools/ci/jobs.toml"
WORKFLOW = ".github/workflows/ci.yml"
# ci.yml jobs that are not planned: the planner itself, cancellation and the gate.
UNPLANNED = ("plan", "supersede", "ci-ok")
# A key covers every tracked path name, so adding or deleting any file changes it.
ALL_PATHS = "@paths"
NO_CACHE_LABEL = "ci:no-cache"
# Bump to invalidate every recorded pass, e.g. when the key's meaning changes.
KEY_VERSION = "1"


def git(*args: str, check: bool = True) -> str:
    result = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True, check=False)
    if check and result.returncode:
        raise SystemExit(f"git {' '.join(args)} failed: {result.stderr.strip()}")
    return result.stdout if result.returncode == 0 else ""


# ---------------------------------------------------------------------------------------------
# Patterns


def compile_pattern(pattern: str) -> re.Pattern[str]:
    """A gitignore-style pattern as a regex over repository-relative paths.

    A trailing `/` matches everything below a directory; a leading `/` or any inner `/` anchors
    the pattern at the root, otherwise it matches a name at any depth; `**` crosses directories,
    `*` and `?` do not. A pattern also matches everything below a directory it names.
    """
    directory = pattern.endswith("/")
    body = pattern.rstrip("/")
    anchored = body.startswith("/") or "/" in body
    body = body.lstrip("/")
    regex = ""
    i = 0
    while i < len(body):
        if body.startswith("**/", i):
            regex += "(?:.*/)?"
            i += 3
        elif body.startswith("**", i):
            regex += ".*"
            i += 2
        elif body[i] == "*":
            regex += "[^/]*"
            i += 1
        elif body[i] == "?":
            regex += "[^/]"
            i += 1
        else:
            regex += re.escape(body[i])
            i += 1
    prefix = "" if anchored else "(?:.*/)?"
    suffix = "/.*" if directory else "(?:/.*)?"
    return re.compile(f"^{prefix}{regex}{suffix}$")


@dataclass
class Patterns:
    raw: list[str]
    compiled: list[re.Pattern[str]] = field(init=False)
    all_paths: bool = field(init=False)

    def __post_init__(self) -> None:
        self.all_paths = ALL_PATHS in self.raw
        self.compiled = [compile_pattern(p) for p in self.raw if not p.startswith("@")]

    def match(self, path: str) -> bool:
        return any(p.match(path) for p in self.compiled)

    def __add__(self, other: Patterns) -> Patterns:
        return Patterns(self.raw + other.raw)


# ---------------------------------------------------------------------------------------------
# Configuration


@dataclass
class Unit:
    """A job, or one part of a job that runs each part as a matrix leg."""

    job: str
    part: str | None
    inputs: Patterns
    selects: Patterns
    on_push: bool

    @property
    def name(self) -> str:
        return f"{self.job}:{self.part}" if self.part else self.job


@dataclass
class Config:
    planner: Patterns
    inert: Patterns
    units: list[Unit]

    @property
    def jobs(self) -> list[str]:
        return list(dict.fromkeys(u.job for u in self.units))

    def parts(self, job: str) -> list[str]:
        return [u.part for u in self.units if u.job == job and u.part]


def load_config(text: str) -> Config:
    data = tomllib.loads(text)
    planner = Patterns(data["planner"]["paths"])
    units = []
    for job, table in data["jobs"].items():
        inputs = Patterns(table.get("inputs", []))
        selects = Patterns(table["selects"]) if "selects" in table else None
        on_push = table.get("on_push", True)
        parts = table.get("parts", {})
        if not parts:
            units.append(Unit(job, None, inputs, selects or inputs, on_push))
        for part, part_table in parts.items():
            part_inputs = inputs + Patterns(part_table.get("inputs", []))
            units.append(Unit(job, part, part_inputs, selects or part_inputs, on_push))
    return Config(planner, Patterns(data.get("files", {}).get("inert", [])), units)


def workflow_blocks(text: str) -> tuple[str, dict[str, str]]:
    """The workflow's header (everything before `jobs:`) and each job's block, by job ID."""
    header, _, body = text.partition("\njobs:\n")
    blocks: dict[str, str] = {}
    current = None
    for line in body.splitlines(keepends=True):
        match = re.match(r"^  ([A-Za-z0-9_-]+):\s*$", line)
        if match:
            current = match.group(1)
            blocks[current] = ""
        if current is not None:
            blocks[current] += line
    return header, blocks


# ---------------------------------------------------------------------------------------------
# Planning


@dataclass
class Event:
    name: str  # pull_request, push, schedule, workflow_dispatch or local
    base: str | None  # None: no base, so every job is selected
    head: str
    use_cache: bool
    reason: str = ""  # why the cache is bypassed


@dataclass
class Plan:
    run: dict[str, bool]
    keys: dict[str, str]
    parts: dict[str, list[str]]
    rows: list[tuple[str, str, str]]


def tree(rev: str) -> dict[str, str]:
    """Every tracked file at `rev` with its blob ID."""
    entries = {}
    for line in git("ls-tree", "-r", "--full-tree", "-z", rev).split("\0"):
        if not line:
            continue
        meta, path = line.split("\t", 1)
        mode, kind, blob = meta.split()
        if kind == "blob":
            entries[path] = f"{mode} {blob}"
    return entries


def changes(base: str, head: str) -> list[tuple[str, str]]:
    """(status, path) for every file that differs. Renames count as a deletion and an addition."""
    out = git("diff", "--name-status", "--no-renames", "-z", base, head)
    fields = [f for f in out.split("\0") if f]
    return list(zip(fields[0::2], fields[1::2], strict=True))


def unit_key(unit: Unit, config: Config, files: dict[str, str], header: str, block: str) -> str:
    digest = hashlib.sha256()
    for part in (KEY_VERSION, unit.name, header, block):
        digest.update(part.encode())
        digest.update(b"\0")
    reads = unit.inputs + config.planner
    for path in sorted(files):
        if reads.match(path):
            digest.update(f"{path} {files[path]}\n".encode())
    if reads.all_paths:
        digest.update("\n".join(sorted(files)).encode())
    name = unit.job + (f"-{unit.part}" if unit.part else "")
    return f"ci-{name}-{digest.hexdigest()[:40]}"


def plan(
    config: Config,
    event: Event,
    workflow: str,
    lookup: Callable[[str], bool] | None,
) -> Plan:
    files = tree(event.head)
    header, blocks = workflow_blocks(workflow)
    changed = changes(event.base, event.head) if event.base else []
    paths = [path for _, path in changed]
    added_or_deleted = any(status in ("A", "D") for status, _ in changed)
    every = event.base is None or event.name in ("schedule", "workflow_dispatch")
    planner_changed = [p for p in paths if config.planner.match(p)]
    # An edit to one job's block in ci.yml selects that job. An edit to the header or to an
    # unplanned job (the planner, the gate) selects every job.
    workflow_changed: set[str] = set()
    if event.base and WORKFLOW in paths:
        base_header, base_blocks = workflow_blocks(
            git("show", f"{event.base}:{WORKFLOW}", check=False)
        )
        workflow_changed = {
            job for job in {*blocks, *base_blocks} if blocks.get(job) != base_blocks.get(job)
        }
        if base_header != header or workflow_changed & set(UNPLANNED):
            planner_changed.append(WORKFLOW)

    selected: dict[str, str] = {}
    for unit in config.units:
        if every:
            reason = "full run"
        elif event.name == "push" and unit.on_push:
            reason = "push"
        elif planner_changed:
            reason = f"planner: {planner_changed[0]}"
        elif unit.job in workflow_changed:
            reason = f"its block in {WORKFLOW}"
        else:
            hits = [p for p in paths if unit.selects.match(p)]
            if hits:
                reason = hits[0] + (f" (+{len(hits) - 1})" if len(hits) > 1 else "")
            elif unit.selects.all_paths and added_or_deleted:
                reason = "a file was added or deleted"
            else:
                continue
        selected[unit.name] = reason

    keys = {u.name: unit_key(u, config, files, header, blocks.get(u.job, "")) for u in config.units}
    cached: set[str] = set()
    if lookup and event.use_cache and selected:
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            hits = pool.map(lambda name: (name, lookup(keys[name])), selected)
            cached = {name for name, hit in hits if hit}

    run = {job: False for job in config.jobs}
    parts: dict[str, list[str]] = {job: [] for job in config.jobs if config.parts(job)}
    rows = []
    for unit in config.units:
        if unit.name not in selected:
            rows.append((unit.name, "skipped", "not affected"))
        elif unit.name in cached:
            rows.append((unit.name, "passed before", selected[unit.name]))
        else:
            rows.append((unit.name, "runs", selected[unit.name]))
            run[unit.job] = True
            if unit.part:
                parts[unit.job].append(unit.part)
    return Plan(run, keys, parts, rows)


# ---------------------------------------------------------------------------------------------
# GitHub


class GitHub:
    def __init__(self, repository: str, token: str):
        self.repository = repository
        self.token = token

    def get(self, path: str) -> dict | list:
        request = urllib.request.Request(
            f"https://api.github.com/repos/{self.repository}/{path}",
            headers={
                "Accept": "application/vnd.github+json",
                "Authorization": f"Bearer {self.token}",
                "X-GitHub-Api-Version": "2022-11-28",
            },
        )
        with urllib.request.urlopen(request, timeout=20) as response:
            return json.load(response)

    def passed(self, key: str) -> bool:
        """A live marker artifact named `key` from a run of this repository, not a fork."""
        try:
            found = self.get(f"actions/artifacts?name={urllib.parse.quote(key)}&per_page=10")
        except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as error:
            sys.stdout.write(f"::warning::Could not look up the pass marker {key}: {error}\n")
            return False
        for artifact in found.get("artifacts", []):
            run = artifact.get("workflow_run") or {}
            if (
                not artifact.get("expired")
                and run.get("head_repository_id") is not None
                and run.get("head_repository_id") == run.get("repository_id")
            ):
                return True
        return False


def github_event() -> Event:
    name = os.environ["GITHUB_EVENT_NAME"]
    payload = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    head = git("rev-parse", "HEAD").strip()
    if name == "pull_request":
        pull = payload["pull_request"]
        # The checkout is the merge commit; its first parent is the branch it merges into.
        base = git("rev-parse", "--verify", "--quiet", "HEAD^1", check=False).strip() or None
        if pull["head"]["repo"]["full_name"] != os.environ["GITHUB_REPOSITORY"]:
            return Event(name, base, head, False, "fork pull requests record and read no passes")
        api = GitHub(os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_TOKEN"])
        # Live, not the event's: a re-run after labelling reads the new labels.
        labels = {label["name"] for label in api.get(f"issues/{pull['number']}/labels")}
        if NO_CACHE_LABEL in labels:
            return Event(name, base, head, False, f"the {NO_CACHE_LABEL} label")
        return Event(name, base, head, True)
    if name == "push":
        before = payload.get("before", "")
        base = None
        if before and set(before) != {"0"}:
            # The checkout is shallow. A force push can name a commit the remote no longer has;
            # then there is no base and every job is selected.
            # The repository is not public and the checkout keeps no credentials, so the token
            # goes in a header for this one command.
            basic = base64.b64encode(f"x-access-token:{os.environ['GITHUB_TOKEN']}".encode())
            header = f"http.https://github.com/.extraheader=AUTHORIZATION: basic {basic.decode()}"
            git("-c", header, "fetch", "--no-tags", "--depth=1", "origin", before, check=False)
            if git("rev-parse", "--verify", "--quiet", f"{before}^{{commit}}", check=False).strip():
                base = before
        return Event(name, base, head, True)
    if name == "workflow_dispatch":
        no_cache = str((payload.get("inputs") or {}).get("no_cache", "false")).lower() == "true"
        return Event(name, None, head, not no_cache, "the no_cache input" if no_cache else "")
    # Scheduled runs check everything from scratch: the inputs' completeness, and what changes
    # outside the repository (advisories, base images, services).
    return Event(name, None, head, False, "scheduled runs use no cache")


def write_outputs(result: Plan) -> None:
    outputs = {
        "run": json.dumps(result.run, separators=(",", ":")),
        "keys": json.dumps(result.keys, separators=(",", ":")),
        "parts": json.dumps(result.parts, separators=(",", ":")),
    }
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
        for name, value in outputs.items():
            out.write(f"{name}={value}\n")


def summary(event: Event, result: Plan) -> str:
    lines = [
        "## CI plan",
        "",
        f"Event `{event.name}`, base `{(event.base or 'none')[:12]}`, "
        f"head `{event.head[:12]}`."
        + (f" The result cache is bypassed: {event.reason}." if not event.use_cache else ""),
        "",
        "| Job | Result | Why |",
        "| --- | --- | --- |",
    ]
    lines += [f"| `{name}` | {state} | {why} |" for name, state, why in result.rows]
    return "\n".join(lines) + "\n"


# ---------------------------------------------------------------------------------------------
# Check


def ci_ok_needs(block: str) -> list[str]:
    needs, inside = [], False
    for line in block.splitlines():
        if re.match(r"^    needs:\s*$", line):
            inside = True
        elif inside and (m := re.match(r"^      - ([A-Za-z0-9_-]+)\s*$", line)):
            needs.append(m.group(1))
        elif inside:
            break
    return needs


def check(config: Config, workflow: str, files: Iterable[str]) -> list[str]:
    files = sorted(files)
    problems = []
    claims = [config.planner, config.inert, *(u.inputs for u in config.units)]
    for path in files:
        if path != WORKFLOW and not any(p.match(path) for p in claims):
            problems.append(f"{path} is read by no job: add it to a job's inputs or files.inert")
    patterns = {*config.planner.raw, *config.inert.raw}
    for unit in config.units:
        patterns |= {*unit.inputs.raw, *unit.selects.raw}
    for pattern in sorted(p for p in patterns if not p.startswith("@")):
        compiled = compile_pattern(pattern)
        if not any(compiled.match(path) for path in files):
            problems.append(f"the pattern {pattern!r} in {CONFIG} matches no tracked file")
    _, blocks = workflow_blocks(workflow)
    planned = [job for job in blocks if job not in UNPLANNED]
    for job in sorted(set(planned) - set(config.jobs)):
        problems.append(f"{WORKFLOW} job {job} has no [jobs.{job}] table in {CONFIG}")
    for job in sorted(set(config.jobs) - set(planned)):
        problems.append(f"[jobs.{job}] in {CONFIG} names no job in {WORKFLOW}")
    for job in UNPLANNED:
        if job not in blocks:
            problems.append(f"{WORKFLOW} has no {job} job")
    needs = ci_ok_needs(blocks.get("ci-ok", ""))
    for job in planned:
        block = blocks[job]
        if job not in needs:
            problems.append(f"ci-ok does not need {job}")
        if f"fromJSON(needs.plan.outputs.run)['{job}']" not in block:
            problems.append(f"{job} does not run on the planner's `run` output")
        if "uses: ./.github/actions/record-pass" not in block:
            problems.append(f"{job} records no pass marker (.github/actions/record-pass)")
    return problems


# ---------------------------------------------------------------------------------------------


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawTextHelpFormatter
    )
    commands = parser.add_subparsers(dest="command", required=True)
    plan_parser = commands.add_parser("plan", help="select jobs and look up their passes")
    plan_parser.add_argument("--github", action="store_true", help="plan this Actions event")
    plan_parser.add_argument("--base", help="diff against this revision (dry run)")
    plan_parser.add_argument("--head", default="HEAD", help="plan this revision (dry run)")
    plan_parser.add_argument(
        "--event", default="pull_request", help="the event a dry run plans (default pull_request)"
    )
    plan_parser.add_argument(
        "--lookup", action="store_true", help="look up passes (GITHUB_TOKEN or gh's token)"
    )
    commands.add_parser("check", help="check that jobs.toml claims every file and matches ci.yml")
    args = parser.parse_args()

    if args.command == "check":
        config = load_config((ROOT / CONFIG).read_text())
        workflow = (ROOT / WORKFLOW).read_text()
        files = git("ls-files", "-z").split("\0")
        problems = check(config, workflow, [f for f in files if f])
        for problem in problems:
            sys.stdout.write(f"::error file={CONFIG}::{problem}\n")
        if not problems:
            sys.stdout.write(f"{CONFIG} claims every tracked file and agrees with {WORKFLOW}.\n")
        return 1 if problems else 0

    if args.github:
        event = github_event()
        api = GitHub(os.environ["GITHUB_REPOSITORY"], os.environ["GITHUB_TOKEN"])
        lookup = api.passed
    else:
        head = git("rev-parse", args.head).strip()
        base = git("merge-base", args.base, head).strip() if args.base else None
        event = Event(args.event, base, head, args.lookup, "" if args.lookup else "a dry run")
        lookup = None
        if args.lookup:
            repository = os.environ.get("GITHUB_REPOSITORY", "spiraldb/o11y.spiral.build")
            token = os.environ.get("GITHUB_TOKEN") or git_credential_token()
            lookup = GitHub(repository, token).passed
    # Read the configuration from the planned commit, so a dry run plans it as CI would.
    config = load_config(git("show", f"{event.head}:{CONFIG}"))
    workflow = git("show", f"{event.head}:{WORKFLOW}")
    result = plan(config, event, workflow, lookup)
    text = summary(event, result)
    sys.stdout.write(text + "\n")
    if args.github:
        write_outputs(result)
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as out:
            out.write(text)
    else:
        sys.stdout.write(json.dumps({"run": result.run, "parts": result.parts}, indent=2) + "\n")
    return 0


def git_credential_token() -> str:
    result = subprocess.run(["gh", "auth", "token"], capture_output=True, text=True, check=False)
    if result.returncode:
        raise SystemExit("--lookup needs GITHUB_TOKEN or a signed-in gh")
    return result.stdout.strip()


if __name__ == "__main__":
    sys.exit(main())
