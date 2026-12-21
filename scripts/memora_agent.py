#!/usr/bin/env python3
"""Launch Cursor Agent with Memora, or explicitly install its project routing rule."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

PLUGIN = Path(__file__).resolve().parents[1] / "plugins/memora"
RULE = Path("rules/repository-analysis.mdc")


def install_rule():
    env = os.environ.copy()
    for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR"):
        env.pop(name, None)
    root = Path(
        subprocess.check_output(["git", "rev-parse", "--show-toplevel"], text=True, env=env).strip()
    )
    target = root / ".cursor/rules/memora-graph.mdc"
    # Use a stable, project-relative path without registering a second plugin.
    source = PLUGIN / "skills/memora-graph"
    guide = Path(".cursor/memora") / source.relative_to(PLUGIN)
    resources = [source / "SKILL.md", *sorted((source / "references").glob("*.md"))]
    files = {root / guide / path.relative_to(source): path.read_bytes() for path in resources}
    rule = (PLUGIN / RULE).read_text()
    header, body = rule.rsplit("---\n", 1)
    rule = (
        header
        + "---\n"
        + (
            "\nFor multi-step repository questions, use the project paths below. "
            "Read the chosen guide before searching source. "
            "Choose by the requested deliverable, even when the question also asks for tests. "
            "Use the last row only if the earlier rows do not apply.\n"
        )
        + body
    )
    for path in resources:
        local = (guide / path.relative_to(source)).as_posix()
        rule = rule.replace(path.name, f"`{local}`")
    files[target] = rule.encode()

    # Preflight every file before installing any. Publish the rule last.
    for path, data in files.items():
        for part in (path, *path.parents):
            if part == root:
                break
            if part.is_symlink():
                sys.exit(f"Refusing to install through a symlink: {part}")
        if path.exists() and (not path.is_file() or path.read_bytes() != data):
            sys.exit(f"Existing file differs, left unchanged: {path}")
    for path, data in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        try:
            with path.open("xb") as output:
                output.write(data)
        except FileExistsError:
            if path.is_symlink() or not path.is_file() or path.read_bytes() != data:
                sys.exit(f"Existing file differs, left unchanged: {path}")
    print(target)


def main():
    if sys.argv[1:] == ["--install-rule"]:
        return install_rule()
    for tool in ("agent", "memora"):
        if not shutil.which(tool):
            sys.exit(f"{tool} must be on PATH")
    # Keep the source repo outside Cursor's workspace. Resolve relative links only
    # in this temporary copy so the same skill works in other plugin hosts.
    with tempfile.TemporaryDirectory(
        prefix="mg-", dir="/tmp" if sys.platform == "darwin" else None
    ) as tmp:
        plugin = shutil.copytree(PLUGIN, Path(tmp) / "memora")
        skill = plugin.resolve() / "skills/memora-graph/SKILL.md"
        content = skill.read_text().replace("](references/", f"]({skill.parent}/references/")
        # Discovery can happen before Cursor has opened the body. Give the model
        # the actual guide directory in the temporary skill listing too.
        header, description, body = content.split("\n", 3)[1:]
        summary = description.removeprefix("description: ")
        if not summary or summary == description:
            sys.exit("Expected a single-line skill description")
        entry = json.dumps(
            f"{summary} Open {skill} and the selected guide under {skill.parent}/references/."
        )
        skill.write_text(f"---\n{header}\ndescription: {entry}\n{body}")
        return subprocess.run(
            ["agent", "--plugin-dir", str(plugin), *sys.argv[1:]], check=False
        ).returncode


if __name__ == "__main__":
    sys.exit(main())
