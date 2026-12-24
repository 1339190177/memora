"""Check whether call packing changes results for excluded or ambiguous references."""
import argparse
from collections import defaultdict
from contextlib import ExitStack
import json
from pathlib import Path
import sys


def probes(case, lang):
    path, caller, _, _ = case["caller"]
    callee = case["callee"][0]
    line = case["site"][0]
    pos = f"`{path}:{line}`"
    other = f"`{path}:{line + 1}`"
    if lang == "en":
        return {
            "exclude_position": f"Show the implementation of {caller} in `{path}`. Do not show {pos}.",
            "exclude_target": f"Show the call at {pos} without `{callee}`.",
            "two_positions": f"Show the calls at {pos} and {other}.",
            "quoted_position": f"Show the implementation of {caller} in `{path}`.\n\n> {pos}",
        }
    return {
        "exclude_position": f"查看 `{path}` 中 {caller} 的实现。不要 {pos}。",
        "exclude_target": f"查看 {pos} 的调用，不看 `{callee}`。",
        "two_positions": f"查看 {pos} 和 {other} 两处调用。",
        "quoted_position": f"查看 `{path}` 中 {caller} 的实现。\n\n> {pos}",
    }


def main():
    from capture import Memora
    from score import memora_rows, read, verify
    from anchored_stopping import anchored

    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("snapshots", "cases", "work", "binary"):
        parser.add_argument(f"--{option}", type=Path, required=True)
    args = parser.parse_args()
    cases = defaultdict(list)
    for row in read(args.cases):
        cases[row["repo"]].append(row)
    args.work.mkdir(parents=True, exist_ok=True)
    cache = {}
    for repo, group in cases.items():
        project = (args.snapshots / repo).resolve()
        with ExitStack() as stack:
            engines = {flag: stack.enter_context(Memora(args.binary, project, args.work, flag, True)) for flag in ("0", "1")}
            for engine in engines.values():
                engine.task("Describe the repository layout.", 2048, None)
            for case in group:
                for lang in ("en", "zh"):
                    for kind, query in probes(case, lang).items():
                        pages = [engine.task(query, 2048, 512)["page"] for engine in engines.values()]
                        raw = list(memora_rows(pages[1]))
                        rows = list(verify(raw, project, cache))
                        if len(rows) != len(raw):
                            raise ValueError(f"Evidence disagrees with checkout at {project}")
                        search = engines["0"].search(query)["hits"]
                        coords = {(path, line) for path, line, _ in rows}
                        print(json.dumps(dict(id=case["id"], lang=lang, probe=kind,
                                              pack_changed=(pages[0] != pages[1]),
                                              anchored_stops=anchored(query, search, coords, project, cache))),
                              flush=True)


if __name__ == "__main__":
    main()
