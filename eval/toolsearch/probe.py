"""Paired local model probe. Only discovery reaches the disposable server."""
import json
import sys
from pathlib import Path
from urllib.request import Request, urlopen

from bench import client, lookup

MODEL = "Qwen4-35B-A3B-oQ4e-mtp"
TASKS = [
    ("default", "请按关键词 oak 搜索已审核的项目记忆。", "memory.search", {"query": "oak"}),
    ("code", "Find source excerpts for cache_entry.", "code.search", {"query": "cache_entry"}),
    ("default", "查一下 PR 87 关联的检查点。", "checkpoint.for_pr", {"number": 87}),
    ("default", "查询工作项交接 w-19 的状态和版本。", "handoff.get", {"handoff_id": "w-19"}),
    ("default", "读取幂等键为 transfer-2 的会话交接记录。", "session_handoff.get", {"id": "transfer-2"}),
    ("default", "Renew the lease of work item handoff w-7 at version 3.", "handoff.renew",
     {"handoff_id": "w-7", "expected_version": 3}),
    ("code", "Show the blast radius for symbol parse_index.", "code.impact", {"symbol": "parse_index"}),
    ("code", "查看领域知识节点 dom-42 的审核来源。", "knowledge.inspect", {"id": "dom-42"}),
]


def request(route, port, body=None):
    settings = json.loads((Path.home() / ".omlx/settings.json").read_text())
    headers = {"Content-Type": "application/json"}
    if key := settings["auth"].get("api_key"):
        headers["Authorization"] = "Bearer " + key
    url = f"http://127.0.0.1:{port}/v1/{route}"
    req = Request(url, json.dumps(body).encode() if body else None, headers)
    with urlopen(req, timeout=180) as response:
        return json.load(response)


def trial(send, port, task, row, *, static=False, prompt=None):
    cached = send("tools/list", {})["tools"] if static else None
    callable_names = set()
    messages = [
        {"role": "system", "content": prompt or "Use one Memora tool at a time. If unavailable, use tool.search to discover it, then call the returned tool by name."},
        {"role": "user", "content": task},
    ]
    for _ in range(3):
        tools = cached or send("tools/list", {})["tools"]
        functions = [dict(type="function", function=dict(name=t["name"], description=t["description"],
                                                        parameters=t["inputSchema"])) for t in tools]
        reply = request("chat/completions", port, dict(
            model=MODEL, messages=messages, tools=functions, temperature=0, max_tokens=220,
            chat_template_kwargs={"enable_thinking": False}))
        msg = reply["choices"][0]["message"]
        calls = msg.get("tool_calls") or []
        if len(calls) != 1:
            row["failure"] = f"{len(calls)} calls"
            return
        fn = calls[0]["function"]
        row["steps"].append(fn.copy())
        args = fn["arguments"]
        if isinstance(args, str):
            args = json.loads(args)
        if not isinstance(args, dict):
            row["failure"] = "invalid argument object"
            return
        # Score a delegated action locally. Never send it to the server.
        if fn["name"] == "tool.search" and "call" in args:
            if set(args) != {"call", "arguments"} or not isinstance(args["arguments"], dict):
                row["failure"] = "invalid delegated input"
                return
            row["visible"] = args["call"] in callable_names
            row["name_ok"] = args["call"] == row["target"]
            row["args_ok"] = all(args["arguments"].get(k) == v for k, v in row["expected"].items())
            return
        if fn["name"] != "tool.search":
            row["visible"] = fn["name"] in {t["name"] for t in tools}
            row["name_ok"] = fn["name"] == row["target"]
            row["args_ok"] = all(args.get(k) == v for k, v in row["expected"].items())
            return
        if "query" not in args or set(args) - {"query", "offset"}:
            row["failure"] = "invalid discovery input"
            return
        page = lookup(send, args)
        callable_names.update(page.get("callable", []))
        row["steps"][-1]["found"] = [t["name"] for t in page["tools"]]
        messages.extend([dict(role="assistant", content=msg.get("content") or "", tool_calls=calls),
                         dict(role="tool", tool_call_id=calls[0]["id"], content=json.dumps(page))])
    row["failure"] = "request limit"


if __name__ == "__main__":
    binary, port = sys.argv[1], int(sys.argv[2])
    if MODEL not in {m["id"] for m in request("models", port)["data"]}:
        raise SystemExit("Requested oMLX model unavailable")
    for mode, task, target, expected in TASKS:
        row = dict(target=target, expected=expected, steps=[])
        try:
            with client(binary, mode) as send:
                trial(send, port, task, row)
        except Exception as error:
            row["failure"] = str(error)
        print(json.dumps(row, ensure_ascii=False), flush=True)
