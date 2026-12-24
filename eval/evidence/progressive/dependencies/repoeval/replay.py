"""Price call-site-first evidence using the anchor in the prompt and captured graph links."""
import argparse
import ast
from collections import Counter, defaultdict
import csv
from functools import cache
from itertools import groupby
import json
from pathlib import Path
import sys

import blake3
import tiktoken

from score import HERE, SOURCE, coverage, memora_rows, read, reference


def imported_edge(hits, path, line):
    owners = {
        (h["start"], h["end"]): h
        for h in hits
        if h["path"] == path and h["kind"] == "function" and h["start"] <= line <= h["end"]
    }
    if not owners:
        return None
    regions = sorted(owners, key=lambda r: r[1] - r[0])
    start, end = regions[0]
    if any(not (a <= start <= end <= b) for a, b in regions):
        return None
    options = defaultdict(set)
    for link in owners[start, end]["callees"]:
        sites = link.get("call_sites") or [
            dict(line=link.get("call_line"), resolution=link.get("resolution"))
        ]
        for site in sites:
            if site["line"] == line:
                key = link["path"], link["start"], link["end"]
                options[key].add(site.get("resolution"))
    if len(options) == 1:
        (target, provenance), = options.items()
        if provenance == {"explicit_import"} and target[0] != path:
            return target
    return None


def category(path):
    parts = path.split("/")
    is_test = (
        bool(set(parts) & {"test", "tests", "spec", "specs", "__tests__"})
        or ".test." in path or ".spec." in path
        or parts[-1].startswith("test_") or "_test." in parts[-1]
    )
    return "test" if is_test else "code"


def wire(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


class Checkout:
    def __init__(self, path):
        self.path = path.resolve()

    @cache
    def source(self, path):
        resolved = (self.path / path).resolve()
        assert resolved.is_relative_to(self.path) and resolved.is_file(), path
        data = resolved.read_bytes()
        return "v8:" + blake3.blake3(data).hexdigest(), data.decode().replace("\r\n", "\n").split("\n")

    @cache
    def statement(self, path, line):
        _, lines = self.source(path)
        # Follow the innermost AST statement enclosing calls that begin on the
        # requested line. Reject a line that identifies multiple statements.
        tree = ast.parse("\n".join(lines))
        parents = {child: node for node in ast.walk(tree) for child in ast.iter_child_nodes(node)}
        ranges = set()
        for call in ast.walk(tree):
            if isinstance(call, ast.Call) and call.lineno == line:
                node = call
                while node in parents and not isinstance(node, ast.stmt):
                    node = parents[node]
                if isinstance(node, ast.stmt):
                    ranges.add((node.lineno, node.end_lineno))
        if len(ranges) == 1:
            start, end = next(iter(ranges))
            return path, start, end
        return None

    @cache
    def record(self, head, path, start, end):
        digest, lines = self.source(path)
        assert 1 <= start <= end <= len(lines), (path, start, end)
        identity = wire([str(self.path), head, path, digest, start, end])
        number = int.from_bytes(blake3.blake3(identity).digest(length=16), "big")
        return dict(end=end, excerpt="\n".join(lines[start-1:end]), handle=f"r{number:039}",
                    path=path, source=category(path), start=start)

    def page(self, template, ranges):
        head = template["head"]
        files = defaultdict(set)
        for path, begin, end in ranges:
            files[path].update(range(begin, end + 1))
        evidence = []
        for path, nums in files.items():
            for _, group in groupby(enumerate(sorted(nums)), key=lambda item: item[1] - item[0]):
                run = [number for _, number in group]
                evidence.append(self.record(head, path, run[0], run[-1]))
        result = dict(template, evidence=evidence + [e for e in template["evidence"] if e["source"] not in SOURCE])
        # A replay cannot know how many lines the live planner would consider
        # after adding a file. Retain the captured omitted_lines metadata.
        while len(wire(result)) != result["used_bytes"]:
            result["used_bytes"] = len(wire(result))
        return result


def pack(checkout, base, seeds, cap, token_cap, encoder):
    def fits(page):
        return page["used_bytes"] <= cap and (
            token_cap is None or len(encoder.encode_ordinary(wire(page).decode())) <= token_cap
        )

    ranges = list(seeds)
    page = checkout.page(base, ranges)
    if not fits(page):
        return base, False
    for item in base["evidence"]:
        if item["source"] in SOURCE:
            block = item["path"], item["start"], item["end"]
            candidate = checkout.page(base, [*ranges, block])
            if fits(candidate):
                page = candidate
                ranges.append(block)
    return page, True


def complete_definitions(hits, coords):
    complete = set()
    for h in hits:
        if h["kind"] != "function":
            continue
        path, start, end = h["path"], h["start"], h["end"]
        if 1 <= start <= end and end - start < len(coords) and all(
            (path, line) in coords for line in range(start, end + 1)
        ):
            complete.add((path, start, end))
    return sorted(complete)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshots", type=Path)
    parser.add_argument("memora", type=Path)
    args = parser.parse_args()
    snapshots = args.snapshots.resolve()
    encoder = tiktoken.get_encoding("cl100k_base")
    cases = {r["id"]: r for r in read(HERE / "cases.jsonl")}
    records = read(args.memora)
    hits = {(r["id"], r["lang"]): r["search"]["hits"] for r in records if "search" in r}
    checkouts = {repo: Checkout(snapshots / repo) for repo in {r["repo"] for r in cases.values()}}
    ref_cache = {}
    writer = None
    totals = defaultdict(Counter)
    for r in records:
        if "search" in r:
            continue
        key = r["id"], r["lang"]
        case = cases[key[0]]
        project = checkouts[case["repo"]]
        cap, tokens = r["cap"], r["tokens"]
        base = r["results"]["0"]["page"]
        ranges = [(s["path"], s["start"], s["end"]) for s in base["evidence"] if s["source"] in SOURCE]
        assert project.page(base, ranges) == base, key
        path, line = case["caller"][0], case["site"][0]
        site = project.statement(path, line)
        target = imported_edge(hits[key], path, line)
        original_rows = list(memora_rows(base))
        original_coords = {(path, line) for path, line, _ in original_rows}
        complete = complete_definitions(hits[key], original_coords)
        grouped, grouped_fits = (base, False)
        protected, protected_fits = (base, False)
        site_only, site_fits = (base, False)
        if site:
            site_only, site_fits = pack(project, base, [site], cap, tokens, encoder)
            if target:
                grouped, grouped_fits = pack(project, base, [site, target], cap, tokens, encoder)
                protected, protected_fits = pack(project, base, [site, target, *complete], cap, tokens, encoder)
        ref = reference(case, project.path, ref_cache)
        data = dict(id=key[0], repo=case["repo"], lang=key[1], cap=cap, tokens=tokens,
                    site_fits=int(site_fits), group_fits=int(grouped_fits), protected_fits=int(protected_fits))
        for name, page in (("base", base), ("site", site_only), ("group", grouped), ("protected", protected)):
            rows = list(memora_rows(page))
            metrics = coverage(rows, ref)
            coords = {(path, line) for path, line, _ in rows}
            data.update((f"{name}_{k}", v) for k, v in metrics.items())
            data[f"{name}_bytes"] = page["used_bytes"]
            data[f"{name}_tokens"] = len(encoder.encode_ordinary(wire(page).decode()))
            data[f"{name}_removed"] = len(original_coords - coords)
            surviving = complete_definitions(hits[key], coords)
            data[f"{name}_definitions_lost"] = len(set(complete) - set(surviving))
            totals[key[1], cap, tokens, name].update(metrics)
            assert page["used_bytes"] <= cap and (tokens is None or data[f"{name}_tokens"] <= tokens)
        assert data["protected_definitions_lost"] == 0
        if writer is None:
            writer = csv.DictWriter(sys.stdout, data, delimiter="\t", lineterminator="\n")
            writer.writeheader()
        writer.writerow(data)
    for group, counts in totals.items():
        print(group, dict(counts), file=sys.stderr)


if __name__ == "__main__":
    main()
