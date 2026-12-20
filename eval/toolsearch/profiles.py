"""Check profiles, recovery and history against an isolated real stdio server."""
import json
from pathlib import Path
import sqlite3
import sys
import tempfile

from bench import client
from workflows import call, seed


def verify(binary, root):
    seed(binary, root)
    history = root / "edges.sqlite"
    for mode in ["standard", "lean", "guided"]:
        flags = ["--tool-profile", mode, "--tool-task", "Show the latest checkpoint files"]
        with client(binary, "default", flags=flags, fixture=root) as send:
            tools = {t["name"]: t for t in send("tools/list", {})["tools"]}
            assert {"checkpoint.list", "checkpoint.show"} <= tools.keys()
            if mode != "standard":
                assert '"uint"' not in json.dumps(tools)
            failure = send("tools/call", dict(name="checkpoint.show", arguments={"id": "wc_missing"}))
            assert failure["isError"]
            if mode != "standard":
                assert "checkpoint.list" in failure["content"][-1]["text"]
            ident = call(send, "checkpoint.list")[0]["id"]
            detail = call(send, "checkpoint.show", id=ident)
            assert detail["changes"][0]["path"] == "src/parcel.rs"
            assert ("branch" in detail) == (mode == "standard")
            assert not send("tools/call", dict(name="tool.search", arguments={"query": "memory.list"}))["isError"]
    flags = ["--tool-profile", "guided", "--tool-task", "Who is the author of the domain knowledge?",
             "--tool-history", str(history)]
    for _ in range(2):
        with client(binary, "default", flags=flags, fixture=root) as send:
            visible = {t["name"] for t in send("tools/list", {})["tools"]}
            assert {"knowledge.query", "knowledge.inspect", "memory.explain"} <= visible
            node = call(send, "knowledge.query", query="retry")[0]
            detail = call(send, "knowledge.inspect", id=node["id"])
            explanation = call(send, "memory.explain", id=detail["node"]["memory_id"])
            assert "codex" in json.dumps(explanation)
    with sqlite3.connect(history) as db:
        assert set(db.execute("SELECT * FROM memora_read_edges")) == {
            ("knowledge.query", "knowledge.inspect", 2),
            ("knowledge.inspect", "memory.explain", 2),
        }


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        verify(sys.argv[1], Path(directory).resolve())
    print("Profiles, recovery and cross-connection read history passed")
