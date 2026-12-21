"""Exercise the release CLI against local checkouts. Models are opt-in and only receive a synthetic fixture."""
import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

# Pin both the expected path and the evidence, including the exact use sites.
CASES = {
    "memora": (
        "3c5221296ffab36344d8d9b7025cad91611cd027",
        "README.md#architecture",
        "crates/memory/src/store.rs::MemoryStore::connection",
        [("README.md", 343, "MemoraService::open"),
         ("crates/runtime/src/lib.rs", 117, "store.connection()")],
        "src/lib.rs::Center::open", 2,
    ),
    "pero": (
        "bab5d83356144475b18861f72b718d992dbc7770",
        "agent/harness/go/session/README.md#ownership-and-durability",
        "agent/harness/go/session/fork.go::cloneEvents",
        [("agent/harness/go/session/README.md", 11, "JSONLSessionPersistence.Attach"),
         ("agent/harness/go/session/persistence.go", 212, "cloneEvents(")],
        "agent/harness/go/session/persistence.go::JSONLSessionPersistence::Attach", 1,
    ),
}


def command(binary, root, *args):
    start = time.perf_counter()
    output = subprocess.check_output(
        [binary, "--home", root.parent / "home", "--db", root.parent / "test.db",
         "--project", root, "graph", *args], cwd=root, timeout=300)
    return json.loads(output) if output else None, round(time.perf_counter() - start, 3)


def validate(snapshot):
    data = json.loads(snapshot.read_bytes())
    assert data["directed"] and data["multigraph"]
    kinds = {n["id"]: n["kind"] for n in data["nodes"]}
    assert len(kinds) == len(data["nodes"])
    references = Counter()
    for link in data["links"]:
        assert link["source"] in kinds and link["target"] in kinds
        assert 0 <= link["confidence"] <= 1
        if link["relation"] == "REFERENCES" and kinds[link["target"]] == "code_symbol":
            references[link["resolution"]] += 1
    assert all(set(group["members"]) <= kinds.keys() for group in data["hyperedges"])
    return dict(nodes=len(kinds), edges=len(data["links"]), code_references=references)


def check_real(binary, parent, name, repo, graphify=False):
    commit, seed, target, sites, caller, hops = CASES[name]
    root = parent / "checkout"
    # The user's checkout may be dirty. Only read its Git objects.
    subprocess.run(["git", "clone", "-q", "--shared", "--no-checkout", repo.resolve(), root], check=True)
    subprocess.run(["git", "checkout", "-q", "--detach", commit], cwd=root, check=True)
    snapshot = parent / "graph.json"
    cold, seconds = command(binary, root, "build", "--output", snapshot)
    initial = hashlib.sha256(snapshot.read_bytes()).digest()
    warm, second = command(binary, root, "build", "--output", snapshot)
    assert initial == hashlib.sha256(snapshot.read_bytes()).digest(), "warm export changed"
    assert cold["coverage"]["markdown_parsed"] == warm["coverage"]["markdown_reused"]
    assert warm["coverage"]["markdown_parsed"] == 0
    report = validate(snapshot)
    report["native_sha256"] = initial.hex()
    assert all(report[k] == cold[k] for k in ("nodes", "edges"))
    path, elapsed = command(binary, root, "path", seed, target, "--relation", "REFERENCES,CALLS")
    assert path["hops"] == 2 and [e["relation"] for e in path["edges"]] == ["REFERENCES", "CALLS"]
    for edge, (file, line, token) in zip(path["edges"], sites):
        assert (edge["source_file"], edge["line"], edge["reversed"]) == (file, line, False)
        assert token in (root / file).read_text().splitlines()[line - 1]
    if name == "memora":
        # Concurrent requests share the same SQLite database, including the
        # Markdown cache. A deferred read -> write upgrade can deadlock them.
        with ThreadPoolExecutor(max_workers=4) as pool:
            reads = [pool.submit(command, binary, root, "path", seed, target,
                                 "--relation", "REFERENCES,CALLS") for _ in range(12)]
            assert all(read.result()[0] == path for read in reads)
            report["parallel_reads"] = len(reads)
    reverse, _ = command(binary, root, "path", target, seed, "--relation", "REFERENCES,CALLS", "--direction", "in")
    assert reverse["hops"] == 2 and all(e["reversed"] for e in reverse["edges"])
    chain, _ = command(binary, root, "chain", caller, target)
    assert chain["hops"] == hops and all(e["relation"] == "CALLS" for e in chain["edges"])
    context, multi = command(binary, root, "query", "--seed", seed, "--direction", "out", "--depth", "2",
                             "--relation", "REFERENCES,CALLS", "--limit", "128", "--budget", "131072")
    assert path["nodes"][-1]["id"] in {n["id"] for n in context["nodes"]}
    groups, partition = command(binary, root, "communities", "--limit", "3")
    assert groups["communities"] and groups["bridges"]
    if graphify:
        from graphify import serve, validate as schema

        export = ("export", "--format", "graphify", "--output", snapshot)
        command(binary, root, *export)
        digest = hashlib.sha256(snapshot.read_bytes()).hexdigest()
        command(binary, root, *export)
        assert hashlib.sha256(snapshot.read_bytes()).hexdigest() == digest, "Graphify export changed"
        report["graphify_sha256"] = digest
        schema.assert_valid(json.loads(snapshot.read_bytes()))
        loaded = serve._read_graph(str(snapshot))
        assert loaded.is_directed() and loaded.is_multigraph()
        assert loaded.number_of_nodes() == cold["nodes"]
        assert loaded.number_of_edges() == cold["edges"]
        assert len(loaded.graph.get("hyperedges", [])) == cold["hyperedges"]
        assert len(serve._communities_from_graph(loaded)) == groups["total"]
        for e in path["edges"]:
            matching = loaded[e["source"]][e["target"]].values()
            assert any(edge["relation"] == e["relation"].lower() and
                       edge["source_file"] == e["source_file"] and
                       edge["provenance"] == e["provenance"] and
                       edge["confidence_score"] == e["confidence"] and
                       edge["source_location"] == f"L{e['line']}" for edge in matching)
        report["graphify_readback"] = True
        report["graphify_bytes"] = snapshot.stat().st_size
    report.update(project=name, commit=commit, symbols=cold["entity_counts"]["code_symbol"],
                  documents=cold["entity_counts"]["document"], groups=groups["total"],
                  ambiguous=cold["coverage"]["ambiguous_mentions"], unresolved=cold["coverage"]["unresolved_mentions"],
                  skipped_sensitive=cold["coverage"]["skipped_sensitive"], weakest=path["confidence"],
                  provenance=path["provenance"], cold_export_s=seconds, warm_export_s=second,
                  path_s=elapsed, query_s=multi, communities_s=partition)
    print(json.dumps(report, sort_keys=True), flush=True)


def check_graphify(binary, parent, upstream):
    # Run against the original v8 loader and query functions when available.
    sys.path.insert(0, str(upstream.resolve()))
    from graphify import serve, validate as schema
    from graphify.extract import extract

    root = parent / "fixture"
    root.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    (root / "guide.md").write_text("# Refund Policy\n\nSee [rules](rules.md#refund-eligibility).\n")
    (root / "rules.md").write_text("# Refund Eligibility\n\n`src.py::validateRefund`\n")
    (root / "flow.md").write_text("# Workflow\n\n1. Check `validateRefund()`\n2. Store `storeRefund()`\n")
    (root / "src.py").write_text("def validateRefund(x):\n    return storeRefund(x)\ndef storeRefund(x):\n    return x\n")
    subprocess.run(["git", "add", "."], cwd=root, check=True)
    snapshot = parent / "graph.json"
    summary, _ = command(binary, root, "build", "--format", "graphify", "--output", snapshot)
    snapshot_data = json.loads(snapshot.read_bytes())
    schema.assert_valid(snapshot_data)
    files = [root / f for f in ("guide.md", "flow.md", "rules.md", "src.py")]
    original = extract(files, cache_root=parent / "cache", root=root, parallel=False)
    # Compare use and definition lines without equating implementation IDs.
    for data, key in [(snapshot_data, "links"), (original, "edges")]:
        nodes = {n["id"]: n for n in data["nodes"]}
        sites = {(e["source_file"], e["source_location"], e["relation"],
                  nodes[e["target"]]["source_location"]) for e in data[key]
                 if e["relation"] in {"references", "calls"}
                 and nodes[e["target"]]["source_file"] == "src.py"}
        assert sites == {("rules.md", "L3", "references", "L1"),
                         ("flow.md", "L3", "references", "L1"),
                         ("flow.md", "L4", "references", "L3"),
                         ("src.py", "L2", "calls", "L3")}, sites
    graph = serve._read_graph(str(snapshot))
    assert graph.number_of_nodes() == summary["nodes"]
    assert graph.number_of_edges() == summary["edges"]
    assert graph.is_directed() and graph.is_multigraph()
    assert graph.graph["hyperedges"] and serve._communities_from_graph(graph)
    for mode in ("bfs", "dfs"):
        text = serve._query_graph_text(graph, "Refund Policy", mode=mode, depth=3)
        assert "Refund Policy" in text and "validateRefund" in text
    for start, end, both, hops in [
        ("Refund Policy", "storeRefund", False, 3),
        ("storeRefund", "Refund Policy", False, 0),
        ("storeRefund", "Refund Policy", True, 3),
    ]:
        original = serve._shortest_path_text(graph, dict(source=start, target=end, undirected=both))
        path, _ = command(binary, root, "path", start, end, *(["--undirected"] if both else []))
        assert path["hops"] == hops and path["found"] == bool(hops)
        assert (f"({hops} hops)" if hops else "No directed path") in original, original
    print("Graphify extraction, schema, loader, multiedges, groups, BFS, DFS and directed/undirected paths passed.", flush=True)


def check_model(binary, parent, port, model):
    """Opt-in, synthetic prose only. The reference run uses llama3.1:8b."""
    root = parent / "fixture"
    root.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    (root / "guide.md").write_text("# Refund Policy\n")
    (root / "src.py").write_text("class RefundService:\n    pass\n")
    (root / "semantics.md").write_text(
        "# Refund authorization\n\nRefund Policy requires Manager Approval.\n"
        "RefundService implements Refund Policy.\n"
        "Manager Approval depends on Identity Verification.\n\n"
        "```python\n# Invisible Example requires Fabricated Record\n```\n")
    subprocess.run(["git", "add", "."], cwd=root, check=True)
    build = ("build", "--llm-port", str(port), "--model", model, "--scope", "semantics.md", "--limit", "1")
    report, _ = command(binary, root, *build)
    metadata = report["model"]
    assert metadata["calls"] == 1 and not metadata["errors"], metadata
    proposals, _ = command(binary, root, "proposals")
    assert all(p["review_state"] == "pending" and p["line"] in (3, 4, 5) for p in proposals)
    candidate = next((p for p in proposals if p["subject"] == "RefundService" and
                      p["relation"] == "IMPLEMENTS" and p["object"] == "Refund Policy"), None)
    assert candidate and candidate["source"].startswith("compound-v1:src.py:"), proposals
    assert candidate["target"] == "section:guide.md#refund-policy"
    route = ("path", "RefundService", "Refund Policy", "--relation", "IMPLEMENTS")
    assert not command(binary, root, *route)[0]["found"]
    assert command(binary, root, *route, "--candidates")[0]["found"]
    command(binary, root, "review", candidate["id"], "approve")
    path, _ = command(binary, root, *route)
    assert path["hops"] == 1 and path["confidence"] == 0.75
    assert path["edges"][0]["line"] == 4 and path["edges"][0]["review_id"] == candidate["id"]
    command(binary, root, "review", candidate["id"], "revoke")
    repeated = command(binary, root, *build)[0]["model"]
    assert (repeated["calls"], repeated["reused"], repeated["staged"]) == (0, 1, 0)
    assert not command(binary, root, *route, "--candidates")[0]["found"]
    print(json.dumps({"inference": metadata, "repeated": repeated, "review": "revoked"}), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--memora", type=Path)
    parser.add_argument("--pero", type=Path)
    parser.add_argument("--graphify-source", type=Path)
    parser.add_argument("--llm-port", type=int, help="opt in to a loopback synthetic extraction test")
    parser.add_argument("--model", default="llama3.1:8b")
    args = parser.parse_args()
    if not (args.memora or args.pero or args.graphify_source or args.llm_port):
        parser.error("select at least one local source")
    binary = args.binary.resolve()
    if args.llm_port:
        with tempfile.TemporaryDirectory() as tmp:
            check_model(binary, Path(tmp), args.llm_port, args.model)
    if args.graphify_source:
        with tempfile.TemporaryDirectory() as tmp:
            check_graphify(binary, Path(tmp), args.graphify_source)
    for name in CASES:
        if repo := getattr(args, name):
            with tempfile.TemporaryDirectory() as tmp:
                check_real(binary, Path(tmp), name, repo, bool(args.graphify_source))


if __name__ == "__main__":
    main()
