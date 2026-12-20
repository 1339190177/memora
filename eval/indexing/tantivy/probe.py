"""Count actual Block-WAND entries in an isolated copy. Do not time this run."""
import collections
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent


def instrument(root):
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    source, = (home / "registry/src").glob("*/tantivy-0.27.0")
    engine = root / "engine"
    shutil.copytree(source, engine)
    file = engine / "src/query/boolean_query/block_wand_union.rs"
    text = file.read_text()
    changes = {
        "scorers.retain(|scorer| scorer.doc() < TERMINATED);": """
    struct Counts(usize, usize, usize);
    impl Drop for Counts {
        fn drop(&mut self) { eprintln!("BMW {} {} {}", self.0, self.1, self.2); }
    }
    let mut counts = Counts(scorers.len(), 0, 0);""",
        "if block_max_score_upperbound <= threshold {": " counts.1 += 1;",
    }
    for pattern, extra in changes.items():
        assert text.count(pattern) == 1
        text = text.replace(pattern, pattern + extra)
    score = "let score = scorers[..pivot_len]"
    assert text.count(score) == 1
    file.write_text(text.replace(score, "counts.2 += 1; " + score))
    shutil.copytree(HERE / "src", root / "src")
    shutil.copy(HERE / "Cargo.lock", root)
    shutil.copy(HERE / "build.rs", root)
    manifest = (HERE / "Cargo.toml").read_text()
    manifest = manifest.replace('"../../../crates/code"', json.dumps(str(HERE.parents[2] / "crates/code")))
    manifest = manifest.replace('tantivy = { version', 'tantivy = { path = "engine", version')
    # Keep the copied library outside the benchmark workspace membership.
    manifest = manifest.replace("[workspace]", '[workspace]\nexclude = ["engine"]')
    (root / "Cargo.toml").write_text(manifest)


def count(log):
    stages = {}
    for line in log.splitlines():
        if line.startswith("QUERY "):
            _, round_id, case, engine, stage = line.split()
            if round_id == "1":
                rows = stages.setdefault((engine, stage), collections.defaultdict(list))
                calls = rows[case]
        elif line.startswith("BMW ") and round_id == "1":
            calls.append(tuple(map(int, line.split()[1:])))
    print("engine\tstage\tqueries\tentered\tcalls\tmulti_calls\tlow_bound_advances\tscored_pivots")
    for (engine, stage), rows in sorted(stages.items()):
        calls = [c for group in rows.values() for c in group]
        assert engine in ("wand", "porter") or not calls
        print(engine, stage, len(rows), sum(map(bool, rows.values())), len(calls),
              sum(n > 1 for n, _, _ in calls), sum(a for _, a, _ in calls),
              sum(s for _, _, s in calls), sep="\t")
    assert any(calls for calls in stages["wand", "pipeline"].values())


if __name__ == "__main__":
    db, cases = map(lambda s: Path(s).resolve(), sys.argv[1:])
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        instrument(root)
        subprocess.run(["cargo", "build", "--quiet", "--release", "--offline",
                        "--target-dir", "target"], cwd=root, check=True)
        result = subprocess.run(["target/release/memora-wand-bench", db, cases, "bench", "1", "1"],
                                cwd=root, env=dict(os.environ, MEMORA_WAND_PROBE="1"),
                                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        if result.returncode:
            sys.exit(result.stderr)
        count(result.stderr)
