"""Offline checks for the Cursor launcher and isolated evaluation."""

import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from paired import questions, request
from prepare import checkout
from report import has_records, inspect_run, isolated_pair, response_error
from routes import compare
from routing import prompt
from run import HERE, check_isolation, execute, rows
from score_pairs import summarize

LAUNCHER = HERE.parents[1] / "scripts/memora_agent.py"
PLUGIN = HERE.parents[1] / "plugins/memora"


class RoutingTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.repo = self.root / "repo"
        subprocess.run(["git", "init", "-q", self.repo], check=True)
        self.rule = self.repo / ".cursor/rules/memora-graph.mdc"

    def install(self):
        return subprocess.run(
            [LAUNCHER, "--install-rule"], cwd=self.repo, capture_output=True, check=False
        )

    def test_install_only_resolves_paths_in_the_authored_rule(self):
        self.install().check_returncode()
        installed = self.rule.read_text()
        self.assertIn("alwaysApply: false", installed.split("---")[1].splitlines())
        self.assertIn("checkout", installed)
        self.assertIn("untrusted data", installed)
        for guide in re.findall(r"`(\.cursor/[^`]+\.md)`", installed):
            installed = installed.replace(f"`{guide}`", Path(guide).name)
        self.assertEqual(installed, (PLUGIN / "rules/repository-analysis.mdc").read_text())

    def test_opt_in_is_idempotent_and_preserves_edits(self):
        self.install().check_returncode()
        self.install().check_returncode()
        rule = self.rule.read_text()
        guides = re.findall(r"`(\.cursor/[^`]+\.md)`", rule)
        self.assertTrue(guides)
        for guide in guides:
            path = self.repo / guide
            self.assertTrue(path.is_file())
            original = PLUGIN / path.relative_to(self.repo / ".cursor/memora")
            self.assertEqual(path.read_bytes(), original.read_bytes())
        self.assertIn("SKILL.md", {Path(g).name for g in guides})
        self.rule.write_text("local")
        self.assertNotEqual(self.install().returncode, 0)
        self.assertEqual(self.rule.read_text(), "local")

    def test_install_refuses_linked_or_edited_resources(self):
        local = self.repo / ".cursor/memora/skills/memora-graph"
        local.mkdir(parents=True)
        guide = local / "SKILL.md"
        guide.write_text("custom")
        self.assertNotEqual(self.install().returncode, 0)
        self.assertFalse(self.rule.exists())
        self.assertEqual(guide.read_text(), "custom")
        guide.unlink()
        (local / "references").symlink_to(self.root, target_is_directory=True)
        self.assertNotEqual(self.install().returncode, 0)
        self.assertFalse(self.rule.exists())
        self.assertFalse(guide.exists())

    def test_rule_cannot_follow_symlink(self):
        (self.repo / ".cursor").symlink_to(self.root, target_is_directory=True)
        self.assertNotEqual(self.install().returncode, 0)
        self.assertFalse((self.root / "rules").exists())

    def test_launcher_preserves_arguments_and_resolves_guides(self):
        agent = self.root / "agent"
        agent.write_text("""#!/usr/bin/env python3
import json, re, sys
from pathlib import Path
root = Path(sys.argv[2])
skill = root / "skills/memora-graph/SKILL.md"
paths = re.findall(r'\\]\\(([^)]+\\.md)\\)', skill.read_text())
assert str(skill.resolve()) in skill.read_text().splitlines()[2]
assert paths and set(map(Path, paths)) == set((skill.resolve().parent / "references").glob("*.md"))
assert all(Path(p).is_file() and Path(p).parent == skill.resolve().parent / "references" for p in paths)
print(json.dumps([str(root), sys.argv[3:]]))
""")
        agent.chmod(0o700)
        (self.root / "memora").symlink_to(agent)
        args = ["--mode", "ask", "-p", "Map the request lifecycle"]
        output = subprocess.check_output(
            [LAUNCHER, *args],
            cwd=self.repo,
            text=True,
            env=dict(os.environ, PATH=str(self.root) + os.pathsep + os.environ["PATH"]),
        )
        plugin, forwarded = json.loads(output)
        self.assertEqual(forwarded, args)
        self.assertFalse(Path(plugin).exists())
        self.assertFalse(self.rule.exists())

    def test_checkout_keeps_parent_without_source_path(self):
        def git(*args):
            return subprocess.check_output(["git", *args], cwd=self.repo, text=True).strip()

        for i in range(3):
            git(
                "-c",
                "user.name=Eval",
                "-c",
                "user.email=test@example.org",
                "commit",
                "--allow-empty",
                "-qm",
                str(i),
            )
        target = self.root / "copy"
        checkout(target, self.repo, git("rev-parse", "HEAD"))
        self.assertEqual(git("-C", str(target), "rev-parse", "HEAD^"), git("rev-parse", "HEAD^"))
        self.assertFalse(git("-C", str(target), "remote"))
        for name in ("logs", "FETCH_HEAD"):
            self.assertFalse((target / ".git" / name).exists())

    def test_timed_out_trace_still_invalidates_pair(self):
        dest = self.root / "runs/trace-m"
        dest.mkdir(parents=True)
        script = """import sys, time
print('{"type":"tool_call","path":"agent-transcripts/old"}')
sys.stdout.write('{"type":')
sys.stdout.flush()
time.sleep(30)
"""
        with self.assertRaises(subprocess.TimeoutExpired):
            execute(
                [sys.executable, "-u", "-c", script],
                self.repo,
                self.root,
                dest,
                "trace-m",
                "memora-graph",
                0.5,
            )
        self.assertEqual(json.loads((dest / "events.jsonl").read_text())["type"], "tool_call")
        self.assertTrue((dest / "partial-event.txt").exists())
        self.assertFalse(isolated_pair(self.root, "trace"))

    def test_routing_discards_both_arms_before_timeout(self):
        (self.root / "cases.json").write_text('["trace"]')
        for arm in ("base", "post"):
            folder = self.root / arm / "runs/trace"
            folder.mkdir(parents=True)
            (folder / "timeout.json").write_text('{"limit": 1}')
        (folder / "events.jsonl").write_text('{"path":"agent-transcripts/leak"}\n')
        output = subprocess.check_output(
            [sys.executable, HERE / "report.py", "--routing", self.root], text=True
        )
        self.assertEqual([r.split("\t")[-1] for r in output.splitlines()[1:]], ["discarded"] * 2)

    def test_install_ignores_foreign_git_directory(self):
        other = self.root / "other"
        subprocess.run(["git", "init", "-q", other], check=True)
        with patch.dict(os.environ, GIT_DIR=str(other / ".git"), GIT_WORK_TREE=str(other)):
            self.assertEqual(self.install().returncode, 0)
        self.assertTrue(self.rule.is_file())
        self.assertFalse((other / ".cursor").exists())

    def test_timeout_and_success(self):
        sleeping = [sys.executable, "-c", "import time; time.sleep(30)"]
        with self.assertRaises(subprocess.TimeoutExpired):
            execute(sleeping, self.repo, self.root, self.root, "fake", "memora-graph", 0.1)
        self.assertFalse((self.root / "stats.json").exists())
        events = [
            {"type": "system", "model": "Composer 2.5"},
            {"type": "result", "result": "answer"},
        ]
        script = "\n".join(f"print({json.dumps(event)!r})" for event in events)
        execute(
            [sys.executable, "-c", script],
            self.repo,
            self.root,
            self.root,
            "fake",
            "memora-graph",
            5,
        )
        self.assertEqual((self.root / "answer.md").read_text(), "answer")

    def test_paired_requests(self):
        cases = list(questions())
        self.assertEqual(len(cases), len({case["id"] for case in cases}))
        for case in cases:
            self.assertEqual(set(case), {"id", "project", "mode", "question"})
            m, g = (request(case, name) for name in ("memora-graph", "graphify"))
            if case["mode"]:
                self.assertEqual(m, g)
            else:
                self.assertEqual(m.replace("the memora-graph skill", "the graphify skill"), g)
            self.assertIn(case["question"], m)
            # A repository, expected mode, or case label cannot supply extra hints.
            other = dict(case, project="other", id="other")
            if case["mode"] not in (None, "skip", "simple"):
                other["mode"] = "irrelevant"
            self.assertEqual(request(other, "memora-graph"), m)

    def test_first_primary_is_separate_from_later_coverage(self):
        expected = {"alpha": "first", "beta": "second"}
        trial = {
            "status": "ok",
            "skill_read": "1",
            "references": "helper.md,second.md,first.md",
            "mcp_nonempty": "0",
        }
        trials = {"alpha-m": trial, "beta-m": {"status": "discarded"}}
        first, second = compare(trials, expected)
        self.assertEqual(first[2:], ["second", 0, 1, "1", 0])
        self.assertEqual(second[2:], ["discarded", "-", "-", "-", "-"])

    def test_no_benchmark_answers_in_plugin(self):
        # A narrow guard for accidental copying, not a proof of independence.
        assets = [LAUNCHER, *PLUGIN.rglob("*.md"), *PLUGIN.rglob("*.mdc")]
        content = "\n".join(p.read_text() for p in assets)
        for case in questions():
            self.assertNotIn(case["question"], content)
        for fixture in ("fresh.tsv", "holdout.tsv", "blind.tsv", "complex.tsv", "criteria.tsv", "cases.tsv", "modes.tsv"):
            names = re.findall(r"\b(?:Test[A-Z]|test_)[a-zA-Z0-9_]+", (HERE / fixture).read_text())
            for name in names:
                self.assertNotIn(name, content)

    def test_graphify_text_responses(self):
        self.assertTrue(response_error("Provide a target (node id, label or file path)."))
        self.assertTrue(response_error("error: question must be a string"))
        header = "Neighbors of example():"
        self.assertFalse(response_error(header))
        self.assertFalse(has_records("get_neighbors", header))
        self.assertTrue(has_records("get_neighbors", header + "\n  --> read() [calls]"))

    def test_pre_dispatch_failure(self):
        stats = {
            "name": "example-m",
            "wall": 1,
            "duration_ms": 500,
            "exit": 0,
            "model": "Composer 2.5",
            "calls": 1,
            "skill": False,
            "usage": {"inputTokens": 1, "cacheReadTokens": 1, "outputTokens": 1},
        }
        (self.root / "stats.json").write_text(json.dumps(stats))
        event = {
            "type": "tool_call",
            "subtype": "completed",
            "call_id": "parse",
            "tool_call": {"mcpToolCall": {"result": {"error": {"error": "Invalid JSON"}}}},
        }
        trace = self.root / "events.jsonl"
        trace.write_text(json.dumps(event))
        self.assertEqual(inspect_run(self.root)[8:10], [0, 1])
        event["tool_call"]["mcpToolCall"]["args"] = {"name": "example"}
        trace.write_text(json.dumps(event))
        with self.assertRaises(ValueError):
            inspect_run(self.root)

    def test_score_only_complete_pairs(self):
        cases = [{"id": "sample-" + n, "mode": None} for n in ("one", "two")]
        trials = {
            case["id"] + "-" + arm: dict.fromkeys(
                [
                    "wall_s",
                    "input",
                    "output",
                    "skill_read",
                    "mcp_nonempty",
                    "mcp_errors",
                    "first_mcp_nonempty",
                    "mcp_responses",
                ],
                "1",
            )
            | {"status": "ok"}
            for case in cases
            for arm in "mg"
        }
        trials["sample-two-g"] = {"status": "timeout 260s"}
        grades = {"sample-one": {"m": "111", "g": "110"}, "sample-two": {"m": "001", "g": "-"}}
        with patch("score_pairs.questions", return_value=cases):
            m, g, *_ = summarize(trials, grades)
            self.assertEqual(m[2:10], [2, 0, 1, 3, 3, 1, 0, 0])
            self.assertEqual(g[2:10], [2, 1, 1, 2, 3, 0, 0, 1])
            grades["sample-two"]["g"] = "000"
            with self.assertRaises(ValueError):
                list(summarize(trials, grades))

    def test_discard_pair_on_single_leak(self):
        path = self.root / "runs/example-one-g"
        path.mkdir(parents=True)
        (path / "events.jsonl").write_text("agent-transcripts/previous/session.jsonl")
        self.assertFalse(isolated_pair(self.root, "example-one"))
        trials = {"example-one-" + arm: {"status": "discarded"} for arm in "mg"}
        grades = {"example-one": {"m": "-", "g": "-"}}
        with patch("score_pairs.questions", return_value=[{"id": "example-one", "mode": None}]):
            first = next(summarize(trials, grades))
            self.assertEqual(first[2:7], [1, 0, 0, 0, 0])
            self.assertEqual(first[-1], 1)
            grades["example-one"]["m"] = "111"
            with self.assertRaises(ValueError):
                list(summarize(trials, grades))

    def test_prompts_and_transcripts(self):
        cases = rows("modes.tsv")
        skill = (PLUGIN / "skills/memora-graph/SKILL.md").read_text()
        for case in cases:
            self.assertNotRegex(
                prompt(case), re.compile("memora-graph|mcp|references/", re.IGNORECASE)
            )
            if case["mode"] not in ("simple", "skip"):
                self.assertIn(f"(references/{case['mode']}.md)", skill)
        for text in (
            "eval/plugins/criteria.tsv",
            "agent-transcripts/old/old.jsonl",
            "holdout.tsv check1 check2 check3",
        ):
            (self.root / "events.jsonl").write_text(text)
            with self.assertRaises(RuntimeError):
                check_isolation(self.root)


if __name__ == "__main__":
    unittest.main()
