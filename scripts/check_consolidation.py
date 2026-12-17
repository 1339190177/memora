"""Local synthetic model. A review must not trigger another inference pass."""
from http.server import BaseHTTPRequestHandler
from socketserver import TCPServer
import json
from pathlib import Path
import subprocess
import tempfile
import threading


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, value):
        body = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        assert self.path == "/v1/models"
        self.reply(dict(data=[dict(id="fixture")]))

    def do_POST(self):
        assert self.path == "/v1/chat/completions"
        self.server.requests += 1
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        data = json.loads(payload["messages"][1]["content"])
        properties = payload["response_format"]["json_schema"]["schema"]["properties"]
        if "claims" in properties:
            result = dict(claims=[dict(title="数据库迁移", kind="constraint",
                                       content="数据库迁移必须可回滚", sources=[data[0]["id"]])])
        elif "groups" in properties:
            result = dict(groups=[dict(keep=1, same=[])], conflicts=[])
        else:
            result = dict(ids=[data["quotes"][0]["id"]], aliases="rollback", same=0, opposite=0)
        self.reply(dict(choices=[dict(finish_reason="stop", message=dict(content=json.dumps(result)))]))


def check(root, server):
    def run(*args):
        return json.loads(subprocess.check_output([
            "target/debug/memora", "--home", root, "--project", root, "--db", root / "local.db", *args],timeout=20))

    rules = root / "AGENTS.md"
    rules.write_text("数据库迁移必须可回滚。\n")
    run("scan")
    command = ("consolidate", "--port", str(server.server_address[1]))
    assert run(*command)["suggestions"] == 1
    first = run("inbox")[0]["id"]
    run("review", str(first), "approve")
    calls = server.requests
    assert run(*command)["unchanged"]
    assert not run("inbox") and server.requests == calls
    rules.write_text("数据库迁移必须可回滚。\n部署前运行集成测试。\n")
    run("scan")
    assert not run(*command)["unchanged"] and server.requests > calls
    assert not run("inbox")


if __name__ == "__main__":
    with TCPServer(("127.0.0.1", 0), Fixture) as server, tempfile.TemporaryDirectory() as root:
        server.requests = 0
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            check(Path(root), server)
        finally:
            server.shutdown()
            thread.join()
    print("Repeated review and new evidence checks passed")
