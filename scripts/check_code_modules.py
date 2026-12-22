"""Exercise module feedback with a deterministic loopback embedding fixture."""

import json
import sqlite3
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


class Embedding(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/v1/models":
            body = json.dumps(
                {"data": [{"id": "Qwen3-Embedding-0.6B-Q8_0", "owned_by": "llamacpp"}]}
            ).encode()
        elif self.path == "/props":
            body = json.dumps(
                {
                    "model_alias": "Qwen3-Embedding-0.6B-Q8_0",
                    "build_info": "fixture",
                    "total_slots": 1,
                }
            ).encode()
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        assert self.path == "/v1/embeddings"
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        data = []
        for i, text in enumerate(payload["input"]):
            self.server.inputs.append(text)
            # Only two definitions and their common ancestor match the query.
            # Neither finalization nor any file summary has a matching vector.
            relevant = text.startswith(("Instruct:", "src/billing\n")) or (
                "Responsibilities:" not in text and "seed_" in text
            )
            vector = [int(relevant), int(not relevant)] + [0] * 1022
            data.append({"index": i, "embedding": vector})
        body = json.dumps({"model": payload["model"], "data": data}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def check(root, server):
    db = root / "index.sqlite"
    directory = root / "src/billing"
    directory.mkdir(parents=True)
    a = directory / "a.rs"
    a.write_text("fn seed_receipt() {}\n")
    (directory / "b.rs").write_text("fn seed_preview_receipt() {}\n")
    (directory / "c.rs").write_text("fn finalize_receipt() {}\n")
    for command in (["init", "-q"], ["add", "src"]):
        subprocess.run(["git", *command], cwd=root, check=True)

    def run(*args):
        return json.loads(
            subprocess.check_output(
                [
                    "target/debug/memora",
                    "--home",
                    root,
                    "--project",
                    root,
                    "--db",
                    db,
                    *args,
                ],
                timeout=15,
            )
        )

    def search(*flags):
        result = run("code", "lookup", "--no-expand", *flags)
        return {h["name"] for h in result["hits"]}

    assert run("code-index")["modules"] == 5
    with sqlite3.connect(db) as conn:
        conn.execute(
            "INSERT OR REPLACE INTO local_models VALUES(1,?)",
            (
                json.dumps(
                    {"embedding": server.server_port, "chat": 18884, "model": ""}
                ),
            ),
        )
        # Simulate an existing chunk index without the module tables.
        conn.executescript(
            "DROP TRIGGER remove_purpose; DROP TABLE code_purpose; DROP TABLE code_module;"
        )
        assert not search("--lexical", "--modules")
        result = run("code-index", "--embed")
        assert (result["reused"], result["embedded"], result["modules"]) == (3, 3, 5)
        assert len(server.inputs) == 8
        assert run("code-index", "--embed")["embedded"] == 0
        assert len(server.inputs) == 8
        assert not search("--modules", "--lexical")
        assert len(server.inputs) == 8
        assert "finalize_receipt" not in search()
        assert "finalize_receipt" in search("--modules")
        assert len(server.inputs) == 10
        a.write_text("fn archive_invoice() {}\n")
        assert "finalize_receipt" not in search("--modules")
        run("code-index")
        changed = {
            row[0]
            for row in conn.execute("SELECT path FROM code_module WHERE vector IS NULL")
        }
        assert changed == {"src", "src/billing", "src/billing/a.rs"}, changed
        assert run("code-index", "--embed")["embedded"] == 1
        assert len(server.inputs) == 15
        assert "finalize_receipt" not in search("--modules")


if __name__ == "__main__":
    with (
        tempfile.TemporaryDirectory() as folder,
        HTTPServer(("127.0.0.1", 0), Embedding) as httpd,
    ):
        httpd.inputs = []
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        try:
            check(Path(folder).resolve(), httpd)
        finally:
            httpd.shutdown()
    print(
        "Module migration, ancestor feedback, cache reuse and stale seed checks passed"
    )
