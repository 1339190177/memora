"""Exercise the real MCP transport with same-path independent worktrees."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

import tiktoken


def run(binary, root):
    names = ["default", "peer"]
    for name, n in zip(names, [17, 81]):
        path = root / name
        path.mkdir()
        (path / "lib.rs").write_text("pub fn evaluate_fee() -> usize { " + str(n) + " }\n")
        def git(*args):
            subprocess.run(["git", "-C", path, *args], check=True)
        git("init", "-q")
        git("add", "lib.rs")
        git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "init")
    cmd = [binary, "--project", root / "default", "--db", root / "db", "--home", root / "home",
           "mcp", "--code", "--workspace", "peer=" + str(root / "peer"),
           "--pin-tool", "code.task", "--pin-tool", "code.read"]
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        def rpc(method, **params):
            message = dict(jsonrpc="2.0", method=method, params=params)
            if not method.startswith("notifications/"):
                message["id"] = 1
            print(json.dumps(message), file=proc.stdin, flush=True)
            if "id" in message:
                for line in proc.stdout:
                    reply = json.loads(line)
                    if reply.get("id") == 1:
                        return reply["result"]
                raise RuntimeError("MCP exited")

        def call(name, error=False, **params):
            reply = rpc("tools/call", name=name, arguments=params)
            assert bool(reply.get("isError")) == error, reply
            return reply["content"][0]["text"]

        rpc("initialize", protocolVersion="2025-06-18", capabilities={},
            clientInfo=dict(name="federation-test", version="1"))
        rpc("notifications/initialized")
        rpc("tools/list")
        query = dict(query="evaluate_fee", lexical=True, budget_tokens=768, budget_bytes=2048)
        for aliases in [[], names + ["unknown"], ["peer", "peer"]]:
            call("code.task", True, **query, workspaces=aliases)
        call("code.task", True, **query, workspace="peer", workspaces=names)
        text = call("code.task", **query, workspaces=names)
        data = json.loads(text)
        assert data["used_bytes"] == len(text.encode()) <= 2048
        assert len(tiktoken.get_encoding("cl100k_base").encode_ordinary(text)) <= 768
        assert set(data["heads"]) == set(names)
        for name, n in zip(names, [17, 81]):
            row = next(r for r in data["evidence"] if r["workspace"] == name and "handle" in r)
            assert row["path"] == "lib.rs" and str(n) in row["excerpt"]
            assert json.loads(call("code.read", workspace=name, handle=row["handle"]))["text"] == row["excerpt"]
            call("code.read", True, workspace=next(a for a in names if a != name), handle=row["handle"])
        (root / name / "lib.rs").write_text("fn changed() {}\n")
        call("code.read", True, workspace=name, handle=row["handle"])
        proc.stdin.close()
        print("Verified alias scope, dual budgets, both reads, wrong-root and stale rejection")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(sys.argv[1], Path(tmp).resolve())
