"""Offline evidence checks for --sites JSONL. Prose still requires human grading."""
import ast
import json
from pathlib import Path
import sys


def matches(report, key):
    _, symbol, path, start, expected = key
    if len(expected[0]) == 2:
        rows = {(row["site"], row["evidence"]) for row in report.get("citations", [])
                if row["symbol"] == symbol}
        return (any(site == f"{path}:{start}" for site, _ in rows)
                and all((f"{path}:{line}", text) in rows for line, text in expected))
    calls = [(row["caller"], row["callee"], row["site"], row["destination"], row["resolution"])
             for row in report.get("calls", [])]
    targets = [(caller, symbol, f"{file}:{line}", path, resolution)
               for caller, file, line, resolution, _ in expected]
    return sorted(calls) == sorted(targets)


def main():
    keys = [ast.literal_eval(s) for s in Path(sys.argv[1]).read_text().splitlines()]
    results = [json.loads(s) for s in sys.stdin if s.strip()]
    if [r["task"] for r in results] != list(range(1, len(keys)+1)):
        raise ValueError("Expected one ordered --sites run")
    for result, key in zip(results, keys):
        report = result.get("report", {})
        print(json.dumps(dict(task=result["task"], evidence=matches(report, key),
                              prose_present=bool(report.get("behavior")))))


if __name__ == "__main__":
    main()
