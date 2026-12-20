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
from client_report import ReportEvidence
from evidence import project
from ground import Turn
from focused import FocusedTurn
from source_view import SourceTurn, without_attributions
from select_evidence import select_search
from staged import CORE, GRANTS, Staged
from verify_citations import Evidence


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
    render = getattr(args, "render_evidence", False)
    evidence = None
    if getattr(args, "verify_citations", False):
        evidence = ReportEvidence() if render else Evidence()
    task = question.rsplit("Answer in at most 120 words. ", 1)[-1]
    focused = getattr(args, "focus_evidence", False)
    source_view = getattr(args, "source_view", False)
    isolate = getattr(args, "isolate_batch", False)
    selective = getattr(args, "select_evidence", False)
    skipped = []
    turn_type = FocusedTurn if focused else Turn
    if source_view:
        turn_type = SourceTurn
    turn = turn_type(task, cited_hit if args.citations else None) if args.grounded else None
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
            if name not in CORE:
                raise ValueError(f"unexpected tool {name}")
            if isolate and source_view and turn.projected:
                # The terminal source is already visible. Pair each outstanding
                # call ID without dispatching it or claiming a server result.
                skipped.append(dict(id=item["id"], name=name))
                text = '{"status":"not_executed"}'
            elif len(calls) >= 8:
                text = "Call budget exhausted"
            else:
                try:
                    params = json.loads(fn["arguments"])
                except (ValueError, TypeError):
                    return dict(calls=calls, blocked=blocked, failure="Invalid model tool arguments")
                if not isinstance(params, dict):
                    return dict(calls=calls, blocked=blocked, failure="Expected an argument object")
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
                    selected = None
                    if selective and source_view and turn.projected and name == "code.search" and not error:
                        selected = select_search(text, turn.roots)
                    if selected is not None:
                        text = selected
                        event["selected"] = True
                    elif args.citations:
                        text = cite(name, params, text, error)
                    elif args.compact_results == "all" or (
                        args.compact_results == "graph" and name == "tool.search"
                    ):
                        text = project(name, params, text, error)
                event["result_bytes"] = len(text.encode())
                if turn:
                    text = turn.observe(rpc, calls, event, text)
                if evidence and not error:
                    if source_view and turn.pending is not None:
                        text = turn.take_view(evidence, json.loads(text)["question_matches"])
                        event["result_bytes"] = 0
                        calls[-1]["result_bytes"] = len(text.encode())
                    else:
                        evidence.observe(name, params, text)
                    if render and name == "tool.search" and "call" in params:
                        evidence.resolved(params["call"], data)
            messages.append(dict(role="tool", tool_call_id=item["id"], content=text))
    record = dict(seconds=round(time.monotonic() - start, 2), calls=calls,
                  blocked=blocked, answer=message.get("content"))
    if source_view:
        record["source_view"] = turn.projected
    if isolate:
        record["skipped"] = skipped
    if evidence and record["answer"]:
        record["review"] = evidence.review(record["answer"])
        if render:
            key = turn.key if focused else None
            report = evidence.render(task, record["answer"], key, prioritize=selective)
            if source_view and turn.projected:
                record["original_behavior"] = report["behavior"]
                prose = without_attributions(record["answer"], report["citations"])
                report = evidence.render(task, prose, key, prioritize=selective)
            record["report"] = report
    return record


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
    parser.add_argument("--verify-citations", action="store_true",
                        help="Check the answer against successful tool results in this turn")
    parser.add_argument("--render-evidence", action="store_true",
                        help="Build references and indexed call tables locally after generation")
    parser.add_argument("--focus-evidence", action="store_true",
                        help="Focus host searches on named symbols and stop on complete short bodies")
    parser.add_argument("--source-view", action="store_true",
                        help="Present complete selected functions as continuous numbered source")
    policy = parser.add_mutually_exclusive_group()
    policy.add_argument("--select-evidence", action="store_true",
                        help="Keep target and one-hop search evidence and prioritize requested outcomes")
    policy.add_argument("--isolate-batch", action="store_true",
                        help="Cancel pending calls after projecting complete source")
    suites = parser.add_mutually_exclusive_group()
    suites.add_argument("--report-tasks", action="store_true", help="Run the six additional report tasks")
    suites.add_argument("--select", action="store_true", help="Run the selective evidence holdout")
    suites.add_argument("--batch", action="store_true", help="Run the batch holdout")
    suites.add_argument("--behavior", action="store_true", help="Run the behavior holdout")
    suites.add_argument("--sites", action="store_true", help="Run the cross-file and repeated-site holdout")
    suites.add_argument("--holdout", action="store_true", help="Use the independent evidence tasks")
    suites.add_argument("--audit", action="store_true", help="Use the six citation check tasks")
    suites.add_argument("--transfer", action="store_true", help="Use the six citation transfer tasks")
    suites.add_argument("--fresh", action="store_true", help="Use the separate six-question set")
    args = parser.parse_args()
    if args.compact_results and not args.staged:
        parser.error("--compact-results requires --staged")
    if args.citations and not (args.grounded and args.compact_results == "graph"):
        parser.error("--citations requires --grounded --staged --compact-results graph")
    if args.verify_citations and not args.citations:
        parser.error("--verify-citations requires --citations")
    if args.render_evidence and not args.verify_citations:
        parser.error("--render-evidence requires --verify-citations")
    if args.focus_evidence and not args.render_evidence:
        parser.error("--focus-evidence requires --render-evidence")
    if args.source_view and not args.focus_evidence:
        parser.error("--source-view requires --focus-evidence")
    if args.select_evidence and not args.source_view:
        parser.error("--select-evidence requires --source-view")
    if args.isolate_batch and not args.source_view:
        parser.error("--isolate-batch requires --source-view")
    suite = "render" if args.report_tasks else next(
        (k for k in ("transfer", "fresh", "audit", "holdout", "sites", "behavior", "batch", "select") if getattr(args, k)), "questions")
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
