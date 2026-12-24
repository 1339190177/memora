"""Score exact checked-out coordinates and separate missed search edges from packing loss."""
import argparse
from collections import Counter, defaultdict
import csv
import json
from pathlib import Path
import re
from statistics import median, quantiles
import sys

HERE = Path(__file__).resolve().parent
SOURCE = {"code", "test", "document"}
LINE = re.compile(r"^ *(\d+)\t(.*)$")


def read(path):
    with path.open() as stream:
        return list(map(json.loads, stream))


def memora_rows(data):
    for item in data["evidence"]:
        if item["source"] not in SOURCE:
            continue
        lines = item["excerpt"].split("\n")
        assert len(lines) == item["end"] - item["start"] + 1
        for line, text in enumerate(lines, item["start"]):
            yield item["path"], line, text.rstrip()


def auggie_rows(body):
    path = None
    for line in body.split("\n"):
        if line.startswith("Path: "):
            path = line[6:].strip()
        elif path and (match := LINE.fullmatch(line)):
            yield path, int(match[1]), match[2].rstrip()


def verify(rows, project, cache):
    for path, line, text in rows:
        key = (project, path)
        if key not in cache:
            root_path = (project / path).resolve()
            cache[key] = (
                root_path.read_text(encoding="utf-8").splitlines()
                if root_path.is_relative_to(project) and root_path.is_file() else []
            )
        source = cache[key]
        if 1 <= line <= len(source) and text.rstrip() == source[line - 1].rstrip():
            yield path, line, text


def prefix(rows, cap):
    used = 0
    last = None
    for path, line, text in rows:
        if not text.strip():
            continue
        heading = f"Path: {path}\n" if path != last else ""
        used += len(f"{heading}{line}\t{text}\n".encode())
        if used > cap:
            break
        yield path, line, text
        last = path


def reference(case, project, cache):
    def points(path, start, end):
        key = (project, path)
        if key not in cache:
            cache[key] = (project / path).read_text(encoding="utf-8").splitlines()
        return {(path, n) for n in range(start, end + 1) if cache[key][n-1].strip()}
    caller, _, start, end = case["caller"]
    callee, _, first, last = case["callee"]
    return (points(caller, *case["site"]), points(callee, first, last), points(caller, start, end))


def coverage(rows, ref):
    coords = {(path, line) for path, line, _ in rows}
    call, callee, caller = [int(points <= coords) for points in ref]
    first = int(bool(rows) and rows[0][0] in {path for path, _ in ref[0]})
    return dict(call=call, callee=callee, both=call * callee, caller=caller, first=first)


def search_signals(hits, case):
    caller, _, start, end = case["caller"]
    callee, _, first, last = case["callee"]
    loc = case["site"][0]

    def matches(hit, path, begin, finish):
        return hit["path"] == path and hit["kind"] == "function" and begin <= hit["start"] <= finish <= hit["end"]

    lead = next((hit for hit in hits if hit["kind"] == "function"), {})
    owners = [hit for hit in hits if matches(hit, caller, start, end)]
    targets = {}
    for hit in owners:
        for link in hit["callees"]:
            sites = link.get("call_sites") or [{"line": link.get("call_line"), "resolution": link.get("resolution"),
                                               "confidence": link.get("confidence")}]
            for site in sites:
                if site["line"] == loc:
                    key = (link["path"], link["name"], link["start"], link["end"])
                    targets[key] = bool(site.get("resolution") == "explicit_import" and site.get("confidence") == 1)
    unique_path, _, target_start, target_end = next(iter(targets)) if len(targets) == 1 else (None, None, 0, 0)
    return dict(
        caller_hit=int(bool(owners)),
        caller_lead=int(any(hit is lead for hit in owners)),
        callee_hit=int(any(matches(hit, callee, first, last) for hit in hits)),
        unique_import=int(len(targets) == 1 and all(targets.values())),
        graph_matches=int(unique_path == callee and first <= target_start <= last <= target_end),
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshots", type=Path)
    parser.add_argument("memora", type=Path)
    parser.add_argument("--auggie", type=Path)
    parser.add_argument("--cases", type=Path, default=HERE / "cases.jsonl")
    parser.add_argument("--verify-tokens", action="store_true",
                        help="Recount cl100k_base tokens and check both wire caps (requires tiktoken).")
    parser.add_argument("--partial", action="store_true")
    parser.add_argument("--preservation", action="store_true",
                        help="Report source coordinates and complete retrieved functions that were removed.")
    args = parser.parse_args()
    snapshots = args.snapshots.resolve()
    cases = {row["id"]: row for row in read(args.cases)}
    encode = None
    if args.verify_tokens:
        import tiktoken
        encode = tiktoken.get_encoding("cl100k_base").encode_ordinary
    memora = read(args.memora)
    auggie = {(row["id"], row["lang"]): row for row in read(args.auggie)} if args.auggie else {}
    aug_rows = {}
    search = {(row["id"], row["lang"]): row["search"]["hits"] for row in memora if "search" in row}
    cache = {}
    aggregates = defaultdict(Counter)
    samples = defaultdict(list)
    changed = set()
    grid = set()
    writer = None
    for row in memora:
        if "search" in row:
            continue
        key = (row["id"], row["lang"])
        case = cases[key[0]]
        project = snapshots / case["repo"]
        cap, tokens = row["cap"], row["tokens"]
        spec = (*key, cap, tokens)
        assert spec not in grid, spec
        grid.add(spec)
        data = dict(id=key[0], repo=case["repo"], lang=key[1], cap=cap, tokens=tokens)
        ref = reference(case, project, cache)
        data.update(search_signals(search.get(key, []), case))
        variants = sorted(row["results"])
        variant_coordinates = {}
        for mode in variants:
            result = row["results"][mode]
            raw = list(memora_rows(result["page"]))
            checked = list(verify(raw, project, cache))
            assert len(raw) == len(checked), spec
            if args.preservation:
                variant_coordinates[mode] = {(p, n) for p, n, _ in checked}
            stats = coverage(checked, ref)
            common = coverage(list(prefix(checked, cap)), ref)
            data.update((f"m{mode}_{k}", v) for k, v in stats.items())
            data.update((f"m{mode}_common_{k}", v) for k, v in common.items())
            data[f"m{mode}_bytes"] = result["page"]["used_bytes"]
            data[f"m{mode}_ms"] = round(result["ms"], 2)
            if encode:
                wire = json.dumps(result["page"], ensure_ascii=False, separators=(",", ":"))
                assert len(wire.encode()) == data[f"m{mode}_bytes"] <= cap, spec
                count = len(encode(wire))
                assert tokens is None or count <= tokens, spec
                data[f"m{mode}_tokens"] = count
            group = (key[1], cap, tokens, mode)
            aggregates[group].update(stats)
            samples[group].append(result["ms"])
        pages = [row["results"][m]["page"] for m in variants]
        data["changed"] = int(any(page != pages[0] for page in pages[1:]))
        if args.preservation:
            initial = variant_coordinates[variants[0]]
            complete = [
                coords for hit in search.get(key, [])
                if hit["kind"] == "function" and 0 < hit["start"] <= hit["end"]
                and hit["end"] - hit["start"] < len(initial)
                and (coords := {(hit["path"], n) for n in range(hit["start"], hit["end"] + 1)}) <= initial
            ]
            non_source = [[e for e in page["evidence"] if e["source"] not in SOURCE] for page in pages]
            assert all(records == non_source[0] for records in non_source), spec
            for mode, coords in variant_coordinates.items():
                data[f"m{mode}_lines_removed"] = len(initial - coords)
                data[f"m{mode}_complete_functions_removed"] = sum(not definition <= coords for definition in complete)
        if data["changed"]:
            changed.add(spec)
        if key in auggie:
            if key not in aug_rows:
                aug_rows[key] = list(auggie_rows(auggie[key]["body"]))
            raw = aug_rows[key]
            full = coverage(list(verify(raw, project, cache)), ref)
            common = coverage(list(verify(prefix(raw, cap), project, cache)), ref)
            data.update((f"aug_full_{k}", v) for k, v in full.items())
            data.update((f"aug_common_{k}", v) for k, v in common.items())
            data["aug_excerpt_bytes"] = len(auggie[key]["body"].encode())
            data["aug_ms"] = round(auggie[key]["ms"], 2)
        else:
            for scope in ("full", "common"):
                data.update((f"aug_{scope}_{k}", "") for k in ("call", "callee", "both", "caller", "first"))
            data.update(aug_excerpt_bytes="", aug_ms="")
        if writer is None:
            writer = csv.DictWriter(sys.stdout, data, delimiter="\t", lineterminator="\n")
            writer.writeheader()
        writer.writerow(data)
    if not args.partial:
        assert len(grid) == len(cases) * 2 * 4 and len(search) == len(cases) * 2
        if args.auggie:
            assert set(auggie) == set(search)
    for group, stats in aggregates.items():
        timings = samples[group]
        p50 = median(timings)
        p95 = quantiles(timings, n=20, method="inclusive")[18] if len(timings) > 1 else timings[0]
        print(group, len(samples[group]), dict(stats), round(p50, 2), round(p95, 2), file=sys.stderr)
    print(f"{len(changed)} changed responses across {len(grid)} pairs. {len(auggie)} Auggie responses.", file=sys.stderr)


if __name__ == "__main__":
    main()
