"""Export comparable Cursor counters and inspect tool responses before grading."""

import argparse
import csv
import json
import sys
from pathlib import Path

from run import check_isolation


def has_records(name, text):
    # A valid request can still return zero matches.
    if name.endswith(("code.context", "code.def", "code.search")):
        result = json.loads(text)
        return any(
            result.get(k)
            for k in ("targets", "related_definitions", "relevant_tests", "hits", "definitions")
        )
    if name.endswith("get_node"):
        return text.startswith("Node:") and "ID:" in text
    if name.endswith("get_neighbors"):
        return text.startswith("Neighbors of ") and any(
            line.startswith(("  --> ", "  <-- ")) for line in text.splitlines()
        )
    if name.endswith("query_graph"):
        # Disambiguation results can still identify several concrete files and nodes.
        return "NODE " in text or (text.startswith("Ambiguous:") and "\n    id: " in text)
    return False  # Other shapes require manual inspection.


def response_error(text):
    # Graphify can return ordinary text on an application error.
    return not text.strip() or text.lstrip().lower().startswith(
        (
            "error:",
            "error executing ",
            "no exact match for ",
            "provide a node label or id",
            "provide a target (",
        )
    )


def response_text(path, item):
    location = item.get("outputLocation")
    if not location:
        return item["text"]
    cached = path / Path(location["filePath"]).name
    if cached.stat().st_size != int(location["sizeBytes"]):
        raise ValueError(f"Incomplete Cursor result: {cached}")
    return cached.read_text()


def inspect_run(path):
    stats = json.loads((path / "stats.json").read_text())
    usage = stats["usage"]
    if not usage or stats["exit"] or stats["model"] != "Composer 2.5":
        raise ValueError(f"Check incomplete or unexpected run {path}")
    skill = "graphify" if stats["name"].endswith("-g") else "memora-graph"
    reference_dir = f"/skills/{skill}/references/"
    references = []
    reference_failures = 0
    texts = []
    started = []
    completed = set()
    nonempty = set()
    rejected = 0
    reads_before_mcp = 0
    for line in (path / "events.jsonl").read_text().splitlines():
        event = json.loads(line)
        if (
            event.get("type") == "tool_call"
            and event.get("subtype") == "started"
            and "mcpToolCall" in event["tool_call"]
        ):
            started.append(event["call_id"])
        if event.get("type") != "tool_call" or event.get("subtype") != "completed":
            continue
        call = event["tool_call"]
        if "mcpToolCall" not in call:
            read = call.get("readToolCall", {})
            requested = read.get("args", {}).get("path", "")
            loaded = read.get("result", {}).get("success", {}).get("path", "")
            if reference_dir in loaded:
                references.append(loaded.split(reference_dir, 1)[1])
            elif reference_dir in requested:
                reference_failures += 1
            is_skill = requested.endswith("SKILL.md") or reference_dir in requested
            if (
                not texts
                and not is_skill
                and any(k in call for k in ("grepToolCall", "readToolCall", "shellToolCall"))
            ):
                reads_before_mcp += 1
            continue
        tool = call["mcpToolCall"]
        call_id = event["call_id"]
        if call_id in completed:
            raise ValueError(f"Duplicate MCP completion in {path}")
        completed.add(call_id)
        # Cursor can reject malformed JSON before dispatch. It emits just a
        # completion, without parsed arguments or a matching start event.
        if call_id not in started and "args" not in tool and "error" in tool["result"]:
            started.append(call_id)
        result = tool["result"].get("success")
        if not result or result.get("isError"):
            rejected += 1
            continue
        text = "\n".join(
            response_text(path, item["text"]) for item in result["content"] if "text" in item
        )
        if response_error(text):
            rejected += 1
            continue
        name = tool["args"]["name"]
        if has_records(name, text):
            nonempty.add(event["call_id"])
        texts.append((name, text))
    if set(started) != completed or len(started) != len(texts) + rejected:
        raise ValueError(f"Unmatched MCP calls in {path}")
    with (path / "mcp.txt").open("w") as out:
        for name, text in texts:
            print(name, text, sep="\n", file=out)
    return [
        stats["name"],
        stats["wall"],
        stats["duration_ms"],
        usage["inputTokens"],
        usage["cacheReadTokens"],
        usage["outputTokens"],
        stats["calls"],
        int(stats["skill"]),
        len(texts),
        rejected,
        reads_before_mcp,
        len(nonempty),
        int(bool(started) and started[0] in nonempty),
        len(references),
        reference_failures,
        ",".join(dict.fromkeys(references)) or "-",
    ]


def isolated_pair(root, case):
    """Reject both answers if either trace includes out-of-scope material."""
    for arm in ("m", "g"):
        path = root / "runs" / f"{case}-{arm}"
        if (path / "events.jsonl").is_file():
            try:
                check_isolation(path)
            except RuntimeError as error:
                print(error, file=sys.stderr)
                return False
    return True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", type=Path, nargs="+")
    layout = parser.add_mutually_exclusive_group()
    layout.add_argument("--routing", action="store_true", help="Compare base and post launches")
    layout.add_argument(
        "--paired", action="store_true", help="Compare isolated Memora and Graphify trials"
    )
    args = parser.parse_args()
    roots = args.roots
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    columns = [
        "case-arm",
        "wall_s",
        "duration_ms",
        "input",
        "cache_read",
        "output",
        "calls",
        "skill_read",
        "mcp_responses",
        "mcp_errors",
        "reads_before_mcp",
        "mcp_nonempty",
        "first_mcp_nonempty",
        "reference_reads",
        "reference_errors",
        "references",
    ]
    writer.writerow(columns + (["status"] if args.routing or args.paired else []))
    paths = []
    if args.routing or args.paired:
        for root in roots:
            for case in json.loads((root / "cases.json").read_text()):
                if args.paired and not isolated_pair(root, case):
                    for arm in ("m", "g"):
                        writer.writerow(
                            [f"{case}-{arm}"] + [""] * (len(columns) - 1) + ["discarded"]
                        )
                    continue
                for arm in ("base", "post") if args.routing else ("m", "g"):
                    path = (
                        root / arm / "runs" / case
                        if args.routing
                        else root / "runs" / f"{case}-{arm}"
                    )
                    if (path / "timeout.json").is_file():
                        limit = json.loads((path / "timeout.json").read_text())["limit"]
                        writer.writerow(
                            [f"{case}-{arm}"] + [""] * (len(columns) - 1) + [f"timeout {limit}s"]
                        )
                        continue
                    if not (path / "stats.json").is_file():
                        parser.error(f"Incomplete pair for {case} in {root}")
                    if args.routing:
                        check_isolation(path)
                    writer.writerow(inspect_run(path) + ["ok"])
        return
    for root in roots:
        completed = sorted((root / "runs").glob("*/stats.json"))
        if not completed:
            parser.error(f"No completed runs under {root}")
        paths.extend(completed)
    for path in paths:
        case, arm = path.parent.name.rsplit("-", 1)
        peer = "g" if arm == "m" else "m"
        if not (path.parent.parent / f"{case}-{peer}" / "stats.json").is_file():
            parser.error(f"Incomplete pair for {case}")
        check_isolation(path.parent)
    for path in paths:
        writer.writerow(inspect_run(path.parent))


if __name__ == "__main__":
    main()
