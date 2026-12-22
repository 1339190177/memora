"""Validate and summarize one release replay log, including mixed workloads."""
import json
import math
import statistics
import sys
from pathlib import Path


def p95(values):
    return sorted(values)[math.ceil(len(values) * 0.95) - 1]


def summarize(path):
    rows = [json.loads(line) for line in path.read_text().splitlines() if line.startswith("{")]
    assert rows, f"no observations in {path}"
    reference = {}
    for mode in dict.fromkeys(row["mode"] for row in rows):
        arm = [row for row in rows if row["mode"] == mode]
        queries = [row for row in arm if row["phase"] == "search"]
        assert [q["id"] for q in queries] == list(range(1, 41))
        mixed = "kind" in queries[0]
        errors = sum(not q["ok"] or not q["semantic"] for q in queries)
        result = dict(run=path.name, policy=mode, mixed=mixed, errors=errors)
        for key in ("encode", "ms"):
            result[f"{key}_p95"] = round(p95([q[key] for q in queries]), 2)
        result["warm_encode_p95"] = round(p95([q["encode"] for q in queries[5:]]), 2)
        for kind, label in (("brief", "Brief"), ("module", "Modules")):
            batches = [r for r in arm if r["phase"] == kind]
            n = sum(r["n"] for r in batches)
            assert n == (320 if mixed else 192)
            measured = [r["tokens"] for r in batches]
            tokens = None if any(value is None for value in measured) else sum(measured)
            digest, = [r["digest"] for r in arm if r["phase"] == "hash" and r["kind"] == label]
            assert reference.setdefault(kind, (digest, tokens)) == (digest, tokens)
            sec = sum(r["ms"] for r in batches) / 1000
            result[kind] = dict(inputs=n, tokens=tokens, batches=len(batches),
                                seconds=round(sec, 3), per_second=round(n / sec, 2))
        # Mixed queries share a batch with the writer. Count it only once.
        predicted = [r for r in arm if r.get("target") and not (mixed and r["phase"] == "search")]
        if predicted:
            for target in sorted({60, 150} | {r["target"] for r in predicted}):
                group = [r for r in predicted if r["target"] == target]
                errors_ms = [abs(r["infer"] - r["predicted"]) for r in group if r["predicted"] is not None]
                result[f"target_{target}"] = dict(
                    batches=len(group), over=sum(r["infer"] > target for r in group),
                    mae_ms=round(statistics.mean(errors_ms), 2) if errors_ms else None,
                )
        print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    for name in sys.argv[1:]:
        summarize(Path(name))
