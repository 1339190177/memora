"""Run natural retrieval questions against a loopback model."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from citations import cite, cited_hit
from evidence import project
from ground import Turn
from staged import CORE, GRANTS, Staged


def run(proc, args, question):
    def rpc(method, params):
        request = dict(jsonrpc="2.0", method=method, params=params)
        if not method.startswith("notifications/"):
            request["id"] = next(ids)
        print(json.dumps(request), file=proc.stdin, flush=True)
        while "id" in request:
            reply = json.loads(proc.stdout.readline())
            if reply.get("id") == request["id"]:
                return reply.get("result", reply)

    ids = iter(range(1, 11))  # initialize, list, then eight requests
    rpc("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                           clientInfo=dict(name="benchmark", version="1")))
    rpc("notifications/initialized", {})
    initial = rpc("tools/list", {})["tools"]
    view = Staged(initial, GRANTS) if args.staged else None
    tools = view.tools if view else [
        dict(type="function", function=dict(name=t["name"], description=t["description"],
                                            parameters=t["inputSchema"])) for t in initial]
    if len(tools) != 4 or {t["function"]["name"] for t in tools} != CORE:
        raise ValueError("unexpected tool set")
    messages = [dict(role="user", content=question)]
    calls = []
    task = question.rsplit("Answer in at most 120 words. ", 1)[-1]
    turn = Turn(task, cited_hit if args.citations else None) if args.grounded else None
    blocked = turn.blocked if turn else []
    start = time.monotonic()
    for _ in range(9):
        payload = dict(model="llama3.1:8b", messages=messages, temperature=0, max_tokens=512)
        if args.staged:
            payload["parallel_tool_calls"] = False
        if len(calls) < 8 and not (turn and turn.finish):
            payload["tools"] = tools
        request = Request(f"http://127.0.0.1:{args.port}/v1/chat/completions",
                          json.dumps(payload).encode(), {"Content-Type": "application/json"})
        try:
            with urlopen(request, timeout=120) as response:
                message = json.load(response)["choices"][0]["message"]
        except HTTPError as exc:
            return dict(calls=calls, blocked=blocked, failure=exc.read().decode()[:500])
        if not message.get("tool_calls"):
            break
        messages.append(message)
        for item in message["tool_calls"]:
            fn = item["function"]
            name = fn["name"]
            if len(calls) >= 8:
                text = "Call budget exhausted"
            else:
                try:
                    params = json.loads(fn["arguments"])
                except (ValueError, TypeError):
                    return dict(calls=calls, blocked=blocked, failure="Invalid model tool arguments")
                if not isinstance(params, dict):
                    return dict(calls=calls, blocked=blocked, failure="Expected an argument object")
                if name not in CORE:
                    raise ValueError(f"unexpected tool {name}")
                if turn and (duplicate := turn.repeat(name, params)):
                    messages.append(dict(role="tool", tool_call_id=item["id"], content=duplicate))
                    continue
                result = rpc("tools/call", dict(name=name, arguments=params))
                error = bool(result.get("isError") or "error" in result)
                text = result["content"][0]["text"] if "content" in result else json.dumps(result)
                event = dict(name=name, arguments=params, error=error)
                if name == "tool.search" and not error:
                    data = json.loads(text)
                    if "call" in params:
                        event["definitions"] = len(data.get("definitions", []))
                    else:
                        event["callable"] = data.get("callable", [])
                calls.append(event)
                if view:
                    text = view.observe(name, params, text, error)
                    if args.citations:
                        text = cite(name, params, text, error)
                    elif args.compact_results == "all" or (
                        args.compact_results == "graph" and name == "tool.search"
                    ):
                        text = project(name, params, text, error)
                event["result_bytes"] = len(text.encode())
                if turn:
                    text = turn.observe(rpc, calls, event, text)
            messages.append(dict(role="tool", tool_call_id=item["id"], content=text))
    return dict(seconds=round(time.monotonic() - start, 2), calls=calls, blocked=blocked, answer=message.get("content"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("source", type=Path, help="R05, R07 and R09 checkout parent")
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--staged", action="store_true")
    parser.add_argument("--compact-results", choices=["graph", "all"],
                        help="Reduce model-visible results after staged discovery")
    parser.add_argument("--grounded", action="store_true",
                        help="Spend one in-budget source lookup on the question and stop repeat reads")
    parser.add_argument("--citations", action="store_true",
                        help="Group call edges and attach source locations to individual lines")
    suites = parser.add_mutually_exclusive_group()
    suites.add_argument("--transfer", action="store_true", help="Use the six citation transfer tasks")
    suites.add_argument("--fresh", action="store_true", help="Use the separate six-question set")
    args = parser.parse_args()
    if args.compact_results and not args.staged:
        parser.error("--compact-results requires --staged")
    if args.citations and not (args.grounded and args.compact_results == "graph"):
        parser.error("--citations requires --grounded --staged --compact-results graph")
    suite = "transfer" if args.transfer else "fresh" if args.fresh else "questions"
    cases = Path(__file__).with_name(f"code-{suite}.tsv").read_text().splitlines()
    with tempfile.TemporaryDirectory() as home:
        indexed = set()
        for i, line in enumerate(cases, 1):
            repo, question = line.split("\t")
            root = (args.source / repo).resolve(strict=True)
            cmd = [args.binary, "--project", root, "--home", home, "--db", Path(home) / f"{repo}.db"]
            if repo not in indexed:
                subprocess.run([*cmd, "code-index"], check=True, stdout=subprocess.DEVNULL)
                indexed.add(repo)
            cmd.extend(["mcp", "--agent", "codex", "--code"])
            for grant in GRANTS:
                cmd.extend(["--allow-tool-call", grant])
            with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as p:
                try:
                    print(json.dumps(dict(task=i, **run(p, args, question))), flush=True)
                finally:
                    p.stdin.close()


if __name__ == "__main__":
    main()
