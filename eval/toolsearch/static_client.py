"""Compare refreshing and static catalogs on the same eight read requests."""
import argparse
import json

from bench import client, lookup
from probe import MODEL, TASKS, request, trial

READS = [
    *TASKS[:2],
    TASKS[6],
    ("default", "列出最近的 3 条记忆。", "memory.list", {"limit": 3}),
    ("code", "Find the definition of process_batch.", "code.def", {"symbol": "process_batch"}),
    ("code", "解释函数 parse_index。", "code.explain", {"symbol": "parse_index"}),
    ("code", "List graph neighbors of cache_entry.", "code.neighbors", {"symbol": "cache_entry"}),
    ("code", "查看 build_cache 的影响范围。", "code.impact", {"symbol": "build_cache"}),
]
# Outside the pinned set. These targets require a client that refreshes its list.
OTHER_READS = [
    TASKS[2], TASKS[7],
    ("code", "Compare Git refs v1 and v2 for semantic changes.", "code.diff", {"base": "v1", "head": "v2"}),
    ("code", "查看函数 parse_index 的语义变更历史。", "code.history", {"symbol": "parse_index"}),
]
GRANTS = ("memory.list", "code.def", "code.explain", "code.neighbors", "code.impact")
PROMPT = "Use one Memora tool at a time. Discover missing tools with tool.search."


def compare(binary, port, *, pin=False, other=False, prefetch=False, preload=False, compact=False, no_grants=False):
    if MODEL not in {m["id"] for m in request("models", port)["data"]}:
        raise SystemExit("Requested oMLX model unavailable")
    for mode, task, target, expected in (OTHER_READS if other else READS):
        grants = GRANTS if mode == "code" else GRANTS[:1]
        if no_grants:
            grants = ()
        flags = ["--tool-task", task] if preload else []
        if compact:
            flags.append("--compact-tools")
        pins = (GRANTS[1:] if mode == "code" else GRANTS[:1]) if pin else ()
        for static in ((False,) if other else (False, True)):
            row = dict(static=static, pins=pins, task=task, target=target, expected=expected, steps=[])
            try:
                with client(binary, mode, grants=grants, pins=pins, flags=flags) as send:
                    if prefetch:
                        # The host knows the request. Only the discovery query reaches MCP.
                        page = lookup(send, {"query": task})
                        row["prefetched"] = [t["name"] for t in page["tools"]]
                    catalog = send("tools/list", {})["tools"]
                    row["bytes"] = len(json.dumps(catalog, separators=(",", ":"), ensure_ascii=False).encode())
                    row["count"] = len(catalog)
                    trial(send, port, task, row, static=static, prompt=PROMPT)
            except Exception as error:
                row["failure"] = str(error)
            row["ok"] = all(row.get(k) for k in ("name_ok", "args_ok", "visible")) and "failure" not in row
            print(json.dumps(row, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    parser.add_argument("port", type=int)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--prefetch", action="store_true", help="Discover using the task before the first model request")
    group.add_argument("--pin", action="store_true", help="Pin the same tools for every task in a mode")
    group.add_argument("--preload", action="store_true", help="Pass the task at server startup")
    parser.add_argument("--compact", action="store_true", help="Use compact tool schemas")
    parser.add_argument("--no-grants", action="store_true", help="Disable delegated calls")
    parser.add_argument("--other", action="store_true", help="Check discovery outside the fixed set")
    compare(**vars(parser.parse_args()))
