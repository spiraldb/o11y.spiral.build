"""Tests for the CI planner: what selects a job, what its key covers and what the check catches."""

from __future__ import annotations

import subprocess
import tempfile
import unittest
from pathlib import Path

import planner

CONFIG = """
[planner]
paths = ["/tools/ci/planner.py", "/tools/ci/jobs.toml"]

[files]
inert = ["*.md"]

[jobs.lint]
inputs = ["*.py", "/.github/", "@paths"]

[jobs.rust]
inputs = ["/crates/", "/Cargo.lock"]

[jobs.image]
on_push = false
inputs = ["/crates/", "/Dockerfile"]
selects = ["/Dockerfile"]

[jobs.qualify]
inputs = ["/scripts/common.py"]

[jobs.qualify.parts.one]
inputs = ["/scripts/one.py"]

[jobs.qualify.parts.two]
inputs = ["/scripts/two.py"]
"""

WORKFLOW = """name: CI
on: {}

jobs:
  plan:
    runs-on: ubuntu-slim
  supersede:
    runs-on: ubuntu-slim
  lint:
    if: fromJSON(needs.plan.outputs.run)['lint']
    steps:
      - uses: ./.github/actions/record-pass
  rust:
    if: fromJSON(needs.plan.outputs.run)['rust']
    steps:
      - uses: ./.github/actions/record-pass
  image:
    if: fromJSON(needs.plan.outputs.run)['image']
    steps:
      - uses: ./.github/actions/record-pass
  qualify:
    if: fromJSON(needs.plan.outputs.run)['qualify']
    steps:
      - uses: ./.github/actions/record-pass
  ci-ok:
    needs:
      - plan
      - lint
      - rust
      - image
      - qualify
    runs-on: ubuntu-slim
"""

FILES = {
    "README.md": "# readme\n",
    "Cargo.lock": "lock\n",
    "Dockerfile": "FROM scratch\n",
    "crates/a/lib.rs": "fn a() {}\n",
    "crates/b/lib.rs": "fn b() {}\n",
    "scripts/common.py": "x = 1\n",
    "scripts/one.py": "x = 1\n",
    "scripts/two.py": "x = 2\n",
    "tools/ci/planner.py": "# planner\n",
    "tools/ci/jobs.toml": CONFIG,
    ".github/workflows/ci.yml": WORKFLOW,
}


class PatternTest(unittest.TestCase):
    def matches(self, pattern: str, path: str) -> bool:
        return bool(planner.compile_pattern(pattern).match(path))

    def test_unanchored_name_matches_at_any_depth(self) -> None:
        self.assertTrue(self.matches("*.md", "README.md"))
        self.assertTrue(self.matches("*.md", "docs/deep/page.md"))
        self.assertFalse(self.matches("*.md", "docs/page.mdx"))

    def test_leading_or_inner_slash_anchors(self) -> None:
        self.assertTrue(self.matches("/Cargo.lock", "Cargo.lock"))
        self.assertFalse(self.matches("/Cargo.lock", "crates/a/Cargo.lock"))
        self.assertTrue(self.matches("deploy/local/x.sh", "deploy/local/x.sh"))
        self.assertFalse(self.matches("deploy/local/x.sh", "other/deploy/local/x.sh"))

    def test_directory_pattern_matches_everything_below(self) -> None:
        self.assertTrue(self.matches("/crates/", "crates/a/src/lib.rs"))
        self.assertFalse(self.matches("/crates/", "crates"))
        self.assertFalse(self.matches("/crates/", "cratesx/lib.rs"))

    def test_star_stays_in_one_directory_and_double_star_crosses(self) -> None:
        self.assertTrue(
            self.matches("/deploy/container/*.Dockerfile", "deploy/container/a.Dockerfile")
        )
        self.assertFalse(self.matches("/adapters/*.go", "adapters/prometheus/main.go"))
        self.assertTrue(self.matches("/adapters/**/*.go", "adapters/prometheus/main.go"))
        self.assertTrue(self.matches("/adapters/**/*.go", "adapters/main.go"))


class PlanTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        self.addCleanup(self.directory.cleanup)
        self.original_root = planner.ROOT
        planner.ROOT = self.root
        self.addCleanup(setattr, planner, "ROOT", self.original_root)
        self.run_git("init", "-q", "-b", "develop")
        self.run_git("config", "user.email", "ci@example.invalid")
        self.run_git("config", "user.name", "CI")
        self.base = self.commit(FILES)

    def run_git(self, *args: str) -> str:
        return subprocess.run(
            ["git", *args], cwd=self.root, check=True, capture_output=True, text=True
        ).stdout.strip()

    def commit(self, files: dict[str, str | None]) -> str:
        for path, text in files.items():
            target = self.root / path
            if text is None:
                target.unlink()
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(text)
        self.run_git("add", "-A")
        self.run_git("commit", "-q", "-m", "change", "--allow-empty")
        return self.run_git("rev-parse", "HEAD")

    def plan(
        self,
        files: dict[str, str | None],
        event: str = "pull_request",
        passed: set[str] | None = None,
        use_cache: bool = True,
    ) -> planner.Plan:
        head = self.commit(files)
        config = planner.load_config((self.root / "tools/ci/jobs.toml").read_text())
        workflow = (self.root / ".github/workflows/ci.yml").read_text()
        base = None if event in ("schedule", "workflow_dispatch") else self.base
        lookup = (lambda key: key in passed) if passed is not None else None
        return planner.plan(config, planner.Event(event, base, head, use_cache), workflow, lookup)

    def test_a_change_selects_the_jobs_that_read_it(self) -> None:
        result = self.plan({"crates/a/lib.rs": "fn a() { 1; }\n"})
        self.assertEqual(
            result.run, {"lint": False, "rust": True, "image": False, "qualify": False}
        )

    def test_prose_selects_nothing(self) -> None:
        result = self.plan({"README.md": "# changed\n"})
        self.assertFalse(any(result.run.values()))

    def test_selects_narrows_selection_but_not_the_key(self) -> None:
        before = self.plan({})
        self.assertFalse(self.plan({"crates/a/lib.rs": "changed\n"}).run["image"])
        after = self.plan({})
        self.assertNotEqual(before.keys["image"], after.keys["image"])
        self.assertTrue(self.plan({"Dockerfile": "FROM busybox\n"}).run["image"])

    def test_parts_run_only_where_their_inputs_changed(self) -> None:
        result = self.plan({"scripts/two.py": "x = 3\n"})
        self.assertTrue(result.run["qualify"])
        self.assertEqual(result.parts["qualify"], ["two"])
        self.assertEqual(
            self.plan({"scripts/common.py": "x = 2\n"}).parts["qualify"], ["one", "two"]
        )

    def test_adding_a_file_selects_jobs_that_read_the_path_list(self) -> None:
        result = self.plan({"notes/new.md": "new\n"})
        self.assertTrue(result.run["lint"])
        self.assertFalse(result.run["rust"])

    def test_a_planner_change_selects_every_job(self) -> None:
        result = self.plan({"tools/ci/planner.py": "# changed\n"})
        self.assertTrue(all(result.run.values()))
        self.assertEqual(result.parts["qualify"], ["one", "two"])

    def test_a_job_block_change_selects_only_that_job(self) -> None:
        workflow = WORKFLOW.replace(
            "    if: fromJSON(needs.plan.outputs.run)['rust']\n",
            "    if: fromJSON(needs.plan.outputs.run)['rust']\n    timeout-minutes: 5\n",
        )
        result = self.plan({".github/workflows/ci.yml": workflow})
        # lint reads every workflow file; rust's block changed.
        self.assertEqual(result.run, {"lint": True, "rust": True, "image": False, "qualify": False})

    def test_a_workflow_header_change_selects_every_job(self) -> None:
        result = self.plan({".github/workflows/ci.yml": WORKFLOW.replace("on: {}", "on: push")})
        self.assertTrue(all(result.run.values()))

    def test_push_selects_every_job_except_those_off_for_pushes(self) -> None:
        result = self.plan({"README.md": "# changed\n"}, event="push")
        self.assertEqual(result.run, {"lint": True, "rust": True, "image": False, "qualify": True})

    def test_scheduled_runs_select_everything(self) -> None:
        result = self.plan({}, event="schedule", use_cache=False)
        self.assertTrue(all(result.run.values()))

    def test_a_passed_key_skips_the_job(self) -> None:
        first = self.plan({"crates/a/lib.rs": "changed\n"})
        result = self.plan(
            {"crates/b/lib.rs": "changed\n"}, passed=set()
        )  # A different input: a different key.
        self.assertTrue(result.run["rust"])
        self.assertNotEqual(first.keys["rust"], result.keys["rust"])
        cached = self.plan({}, passed={result.keys["rust"]})
        # Nothing changed since the last commit, but against the base rust's inputs changed.
        self.assertFalse(cached.run["rust"])
        self.assertIn(("rust", "passed before", "crates/a/lib.rs (+1)"), cached.rows)

    def test_the_cache_is_bypassed_when_asked(self) -> None:
        result = self.plan({"crates/a/lib.rs": "changed\n"})
        again = self.plan({}, passed={result.keys["rust"]}, use_cache=False)
        self.assertTrue(again.run["rust"])

    def test_keys_ignore_unrelated_files_and_include_their_job_block(self) -> None:
        first = self.plan({})
        unrelated = self.plan({"scripts/one.py": "x = 9\n"})
        self.assertEqual(first.keys["rust"], unrelated.keys["rust"])
        self.assertNotEqual(first.keys["qualify:one"], unrelated.keys["qualify:one"])
        self.assertEqual(first.keys["qualify:two"], unrelated.keys["qualify:two"])
        block = self.plan(
            {
                ".github/workflows/ci.yml": WORKFLOW.replace(
                    "  rust:\n", "  rust:\n    timeout-minutes: 5\n"
                )
            }
        )
        self.assertNotEqual(unrelated.keys["rust"], block.keys["rust"])
        self.assertEqual(unrelated.keys["image"], block.keys["image"])


class CheckTest(unittest.TestCase):
    def check(self, files: list[str], workflow: str = WORKFLOW) -> list[str]:
        return planner.check(planner.load_config(CONFIG), workflow, files)

    def test_a_consistent_configuration_passes(self) -> None:
        self.assertEqual(self.check(list(FILES)), [])

    def test_an_unclaimed_file_fails(self) -> None:
        problems = self.check([*FILES, "data/unclaimed.bin"])
        self.assertEqual(len(problems), 1)
        self.assertIn("data/unclaimed.bin is read by no job", problems[0])

    def test_a_pattern_that_matches_nothing_fails(self) -> None:
        problems = self.check([f for f in FILES if f != "Dockerfile"])
        self.assertTrue(any("'/Dockerfile'" in p for p in problems))

    def test_the_workflow_must_agree(self) -> None:
        workflow = WORKFLOW.replace("      - qualify\n", "").replace(
            "    if: fromJSON(needs.plan.outputs.run)['rust']\n", ""
        )
        problems = self.check(list(FILES), workflow)
        self.assertIn("ci-ok does not need qualify", problems)
        self.assertIn("rust does not run on the planner's `run` output", problems)


if __name__ == "__main__":
    unittest.main()
