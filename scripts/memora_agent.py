#!/usr/bin/env python3
"""Launch Cursor Agent with a standalone copy of this checkout's Memora plugin."""

import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def main():
    for tool in ("agent", "memora"):
        if not shutil.which(tool):
            sys.exit(f"{tool} must be on PATH")
    source = Path(__file__).resolve().parents[1] / "plugins/memora"
    # Paths relative to a user's plugin cache can point outside a local plugin.
    # Give Cursor a short standalone root without adding the source repo to its workspace.
    with tempfile.TemporaryDirectory(
        prefix="mg-", dir="/tmp" if sys.platform == "darwin" else None
    ) as tmp:
        plugin = shutil.copytree(source, Path(tmp) / "memora")
        return subprocess.run(
            ["agent", "--plugin-dir", str(plugin), *sys.argv[1:]], check=False
        ).returncode


if __name__ == "__main__":
    sys.exit(main())
