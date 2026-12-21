"""Offline checks for the Cursor launcher and isolated evaluation."""

import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from prepare import checkout
from routing import prompt
from run import HERE, check_isolation, execute, rows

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

    def test_opt_in_is_idempotent_and_preserves_edits(self):
        self.install().check_returncode()
        self.install().check_returncode()
        self.assertEqual(
            self.rule.read_bytes(), (PLUGIN / "rules/repository-analysis.mdc").read_bytes()
        )
        self.rule.write_text("local")
        self.assertNotEqual(self.install().returncode, 0)
        self.assertEqual(self.rule.read_text(), "local")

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
assert len(paths) == 8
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

    def test_prompts_and_transcripts(self):
        cases = rows("modes.tsv")
        skill = (PLUGIN / "skills/memora-graph/SKILL.md").read_text()
        for case in cases:
            self.assertNotRegex(
                prompt(case), re.compile("memora-graph|mcp|references/", re.IGNORECASE)
            )
            if case["mode"] not in ("simple", "skip"):
                self.assertIn(f"(references/{case['mode']}.md)", skill)
        for text in ("eval/plugins/criteria.tsv", "agent-transcripts/old/old.jsonl"):
            (self.root / "events.jsonl").write_text(text)
            with self.assertRaises(RuntimeError):
                check_isolation(self.root)


if __name__ == "__main__":
    unittest.main()
