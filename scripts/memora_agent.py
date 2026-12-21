#!/usr/bin/env python3
"""Launch Cursor Agent with Memora, or explicitly install its project routing rule."""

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
    if any(path.is_symlink() for path in (target.parent.parent, target.parent, target)):
        sys.exit(f"Refusing to install through a symlink: {target}")
    data = (PLUGIN / RULE).read_bytes()
    target.parent.mkdir(parents=True, exist_ok=True)
    try:
        with target.open("xb") as output:
            output.write(data)
    except FileExistsError:
        if not target.is_file() or target.read_bytes() != data:
            sys.exit(f"Existing rule differs, left unchanged: {target}")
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
        skill.write_text(skill.read_text().replace("](references/", f"]({skill.parent}/references/"))
        return subprocess.run(
            ["agent", "--plugin-dir", str(plugin), *sys.argv[1:]], check=False
        ).returncode


if __name__ == "__main__":
    sys.exit(main())
