"""Compare refreshing and static catalogs on the same eight read requests."""
import json
import sys

from bench import client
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
GRANTS = ("memory.list", "code.def", "code.explain", "code.neighbors", "code.impact")
PROMPT = "Use one Memora tool at a time. Discover missing tools with tool.search."


def compare(binary, port):
    if MODEL not in {m["id"] for m in request("models", port)["data"]}:
        raise SystemExit("Requested oMLX model unavailable")
    for mode, task, target, expected in READS:
        grants = GRANTS if mode == "code" else GRANTS[:1]
        for static in (False, True):
            row = dict(static=static, task=task, target=target, expected=expected, steps=[])
            try:
                with client(binary, mode, grants=grants) as send:
                    trial(send, port, task, row, static=static, prompt=PROMPT)
            except Exception as error:
                row["failure"] = str(error)
            row["ok"] = all(row.get(k) for k in ("name_ok", "args_ok", "visible")) and "failure" not in row
            print(json.dumps(row, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    compare(sys.argv[1], int(sys.argv[2]))
