"""Prepare disposable workspaces for run.py. Requires a trusted Graphify checkout."""

import argparse
import json
import shlex
import shutil
import subprocess
from pathlib import Path

from run import HERE, PROJECTS

GRAPHIFY = "2229fd5871a460d383406b889fe3ba1f7108a418"


def configure(root, binary):
    wrapper = root / "bin/memora"
    command = shlex.join(
        [str(binary), "--home", str(root / "home"), "--db", str(root / "home/memora.db")]
    )
    wrapper.write_text(f'#!/bin/sh\nexec {command} "$@"\n')
    wrapper.chmod(0o700)
    config = root / "cursor/cli-config.json"
    allow = ["Mcp(*memora-graph:code.*)", "Mcp(*graphify:*)"]
    allow += [
        f"Shell({cmd})"
        for cmd in (
            "ls",
            "memora code *",
            "graphify def *",
            "graphify callers *",
            "graphify callees *",
            "graphify chain *",
            "graphify importers *",
            "graphify tests *",
            "graphify outline *",
            "graphify query *",
            "graphify explain *",
            "graphify path *",
            "git show *",
            "git diff *",
            "git log *",
            "rg",
            "cat",
            "head",
            "tail",
            "jq",
        )
    ]
    config.write_text(
        json.dumps(
            {"version": 1, "approvalMode": "allowlist", "permissions": {"allow": allow, "deny": []}}
        )
    )
    return wrapper


def checkout(cwd, source, revision):
    # A local clone records the source path in reflogs even after removing origin.
    # The comparison needs only the pinned revision and its first parent.
    subprocess.run(["git", "init", "-q", str(cwd)], check=True)
    git = ["git", "-c", "core.logAllRefUpdates=false"]
    subprocess.run(
        git
        + ["fetch", "-q", "--no-tags", "--no-write-fetch-head", "--depth=2", str(source), revision],
        cwd=cwd,
        check=True,
    )
    subprocess.run(git + ["checkout", "-q", "--detach", revision], cwd=cwd, check=True)


def stage_graphify(root, graphify):
    plugin = root / "g-plugin"
    shutil.copytree(graphify / "skills", plugin / "skills")
    manifest = json.loads((graphify / ".codex-plugin/plugin.json").read_text())
    del manifest["hooks"], manifest["mcpServers"]
    (plugin / ".cursor-plugin/plugin.json").write_text(json.dumps(manifest))
    (plugin / ".mcp.json").write_text(
        json.dumps({"mcpServers": {"graphify": {"command": "graphify-mcp", "args": []}}})
    )
    return plugin


def prepare(root, graphify, binary, project, source):
    if (
        subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=graphify, text=True).strip()
        != GRAPHIFY
    ):
        raise ValueError(f"Expected Graphify {GRAPHIFY}")
    for tool in ("agent", "graphify", "graphify-mcp"):
        if not shutil.which(tool):
            raise FileNotFoundError(tool)
    revision = PROJECTS[project]["revision"]
    root.mkdir(mode=0o700)
    (root / "project").write_text(project)
    for directory in ("cursor", "home", "bin", "g-plugin/.cursor-plugin"):
        (root / directory).mkdir(parents=True)
    # Only use the upstream skill and local stdio server. No install hooks or uvx downloads.
    shutil.copytree(HERE.parents[1] / "plugins/memora", root / "memora")
    stage_graphify(root, graphify)
    wrapper = configure(root, binary)
    for arm in ("m", "g"):
        checkout(root / arm, source, revision)
    subprocess.run([wrapper, "code-index"], cwd=root / "m", check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["graphify", "update", "."], cwd=root / "g", check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="New directory outside both repositories")
    parser.add_argument("graphify", type=Path)
    parser.add_argument("--memora", type=Path, default=HERE.parents[1] / "target/release/memora")
    parser.add_argument("--project", choices=PROJECTS, default="memora")
    parser.add_argument("--source", type=Path, default=HERE.parents[1])
    args = parser.parse_args()
    prepare(
        args.root.resolve(),
        args.graphify.resolve(),
        args.memora.resolve(strict=True),
        args.project,
        args.source.resolve(strict=True),
    )
