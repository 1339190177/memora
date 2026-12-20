"""Long-lived stdio sessions. Never execute a model-selected business action."""
import csv
import json
import sys
from pathlib import Path

from bench import client, lookup
from probe import MODEL, TASKS, request, trial


def size(value):
    return len(json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode())


def catalog(send):
    return send("tools/list", {})["tools"]


def names(tools):
    return {tool["name"] for tool in tools}


def walk(send, mode):
    """Browse every namespace, ending on a page unrelated to the probe tasks."""
    prefixes = ["checkpoint", "knowledge", "handoff", "session_handoff", "session", "memory"]
    if mode == "code":
        prefixes.insert(0, "code")
    for prefix in prefixes:
        offset = 0
        while offset is not None:
            page = lookup(send, dict(query=prefix + ".", offset=offset))
            assert page["tools"]
            yield page
            offset = page["next_offset"]


def replay(binary, mode, window):
    with client(binary, mode, window) as send:
        tools = catalog(send)
        core = names(tools)
        assert len(core) == 4
        searches = recovered = turns = listed_bytes = search_bytes = 0
        peak_count, peak_bytes = len(tools), size(tools)
        for suite in ("cases.tsv", "holdout.tsv", "challenge.tsv"):
            with Path(__file__).with_name(suite).open() as f:
                for row in csv.DictReader(f, delimiter="\t"):
                    target = row["target"]
                    if target == "-" or (mode == "default" and row["mode"] == "code"):
                        continue
                    turns += 1
                    listed_bytes += size(tools)
                    if target in names(tools):
                        continue
                    searches += 1
                    page = lookup(send, dict(query=row["query"]))
                    search_bytes += size(page)
                    tools = catalog(send)
                    assert core | names(page["tools"]) <= names(tools)
                    assert window is None or len(tools) <= window + len(core)
                    listed_bytes += size(tools)
                    peak_count = max(peak_count, len(tools))
                    peak_bytes = max(peak_bytes, size(tools))
                    recovered += int(target in names(tools))
        return [mode, window or "all", turns, turns - searches, searches, recovered,
                peak_count, peak_bytes, listed_bytes, search_bytes, listed_bytes + search_bytes]


def probe(binary, port, window):
    if MODEL not in {m["id"] for m in request("models", port)["data"]}:
        raise SystemExit("Requested oMLX model unavailable")
    for mode in ("default", "code"):
        with client(binary, mode, window) as send:
            for page in walk(send, mode):
                assert names(page["tools"]) <= names(catalog(send))
            for task_mode, task, target, expected in TASKS:
                if mode != task_mode:
                    continue
                tools = catalog(send)
                row = dict(mode=mode, window=window, initial=target in names(tools),
                           count=len(tools), target=target, expected=expected, steps=[])
                try:
                    trial(send, port, task, row)
                except Exception as error:
                    row["failure"] = str(error)
                print(json.dumps(row, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    binary = sys.argv[1]
    if len(sys.argv) > 2:
        probe(binary, int(sys.argv[2]), int(sys.argv[3]) if len(sys.argv) > 3 else None)
    else:
        out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
        out.writerow(["mode", "window", "turns", "visible", "searches", "recovered",
                      "peak_count", "peak_bytes", "listed_bytes", "search_bytes", "total_bytes"])
        for mode in ("default", "code"):
            for limit in (None, 8, 12, 16, 24):
                out.writerow(replay(binary, mode, limit))
