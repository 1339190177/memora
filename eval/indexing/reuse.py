"""After timed bursts, measure linked worktree activation and tracked edits."""

import os
import sqlite3
import subprocess
from contextlib import closing
from time import perf_counter

from automatic import coverage, drained, ready, summary
from bench import PERO, elapsed, event


def first_files(db, root, targets):
    # Read the committed fill sequence after the timed run. Count only symbol
    # inputs, including all file bindings of a deduplicated representation.
    seen = set()
    with closing(sqlite3.connect(db)) as conn:
        rows = conn.execute(
            """SELECT f.path FROM code_filled u JOIN code_ref r ON r.input=u.input
            JOIN code_symbol s ON s.id=r.symbol JOIN code_file f ON f.id=s.file
            WHERE f.project=? ORDER BY u.seq,r.id""",
            (str(root),),
        )
        for count, (path,) in enumerate(rows, 1):
            seen.add(path)
            if count in (512, 1024, 2048, 3074, 8192):
                event(
                    "reach",
                    symbols=count,
                    files=len(seen),
                    target_files=len(targets & seen),
                )


def check(api, db, root, blocks):
    drained(api, db, root)
    first_files(db, root, {q["path"] for b in blocks for _, _, q in b})
    expected = coverage(db, root)
    linked = root.parent / "sibling"
    subprocess.run(
        [
            "git",
            "-c",
            "core.hooksPath=/dev/null",
            "worktree",
            "add",
            "-q",
            "--detach",
            linked,
            PERO,
        ],
        cwd=root,
        env=dict(os.environ, GIT_LFS_SKIP_SMUDGE="1", GIT_NO_LAZY_FETCH="1"),
        check=True,
    )
    start = perf_counter()
    project = api("open_folder", path=str(linked))["id"]

    def status():
        return api(project_id=project)

    s = ready(status, timeout=60)
    event("linked", seconds=elapsed(start), **summary(s))
    if (
        s["cache_hits"] != expected[-1]
        or coverage(db, linked) != expected
        or s["cpu_vectors"]
        or s["primary_vectors"]
    ):
        raise RuntimeError("Unexpected sibling inference")
    with closing(sqlite3.connect(db)) as conn:
        paths = [
            r[0]
            for r in conn.execute(
                """SELECT f.path FROM code_file f WHERE project=? AND path LIKE '%.rs'
            AND EXISTS(SELECT 1 FROM code_symbol s WHERE s.file=f.id) ORDER BY path""",
                (str(root),),
            )
        ]
    files = [linked / paths[i * len(paths) // 33] for i in range(33)]
    original = [file.read_bytes() for file in files]
    for index, (file, text) in enumerate(zip(files, original, strict=True)):
        file.write_bytes(text + f"\npub fn memora_probe_{index}() {{}}\n".encode())
    start = perf_counter()
    s = ready(
        status, lambda x: x["updated"] == 33 and x["symbols"] == 40708, timeout=45
    )
    duration = elapsed(start)
    with closing(sqlite3.connect(db)) as conn:
        counts = [
            conn.execute(
                """SELECT count(*) FROM code_file f JOIN code_symbol s
            ON s.file=f.id WHERE f.project=? AND s.name GLOB 'memora_probe_*'""",
                (str(p),),
            ).fetchone()[0]
            for p in [root, linked]
        ]
        if counts != [0, 33] or s["reused"] != 3303:
            raise RuntimeError("Worktree edit isolation failed")
    event("edit33", seconds=duration, **summary(s))
    for file, text in zip(files, original, strict=True):
        file.write_bytes(text)
    start = perf_counter()
    s = ready(
        status, lambda x: x["updated"] == 33 and x["symbols"] == 40675, timeout=45
    )
    duration = elapsed(start)
    if coverage(db, linked) != expected:
        raise RuntimeError("Restored inputs differ")
    event("restore33", seconds=duration, **summary(s))
    return project
