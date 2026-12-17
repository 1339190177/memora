"""Exercise Memora's ACP process transport without an external provider."""
import http.client
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def agent():
    def emit(**fields):
        print(json.dumps(dict(jsonrpc="2.0", **fields)), flush=True)

    def config(value):
        return [dict(id="model", type="select", category="model", name="Model",
                     currentValue=value, options=[dict(value=v, name=v) for v in ("small", "large")])]

    turns = 0
    for line in sys.stdin:
        message = json.loads(line)
        method = message.get("method")
        if method == "initialize":
            emit(id=message["id"], result=dict(protocolVersion=1, agentCapabilities={}))
        elif method == "session/new":
            assert Path(message["params"]["cwd"]).name == "demo"
            emit(id=message["id"], result=dict(sessionId="demo",configOptions=config("small"),
                 modes=dict(currentModeId="read", availableModes=[dict(id=i,name=i) for i in ("read","plan")])))
        elif method == "session/set_mode":
            assert message["params"]["modeId"]=="plan"
            emit(id=message["id"],result={})
        elif method == "session/set_config_option":
            assert message["params"]["configId"]=="model" and message["params"]["value"]=="large"
            emit(id=message["id"],result=dict(configOptions=config("large")))
        elif method == "session/prompt":
            turns += 1
            assert message["params"]["prompt"][0]["text"] == "hello"
            request = message["id"]
            emit(method="session/update", params=dict(sessionId="demo",update=dict(
                 sessionUpdate="tool_call",toolCallId="1",title="Test",status="in_progress")))
            emit(method="session/update", params=dict(sessionId="demo",update=dict(
                 sessionUpdate="tool_call_update",toolCallId="1",status="failed")))
            emit(id=400, method="session/request_permission", params=dict(
                sessionId="demo", toolCall=dict(toolCallId="1", title="Test"),
                options=[dict(optionId="yes", name="Allow", kind="allow_once")]))
        elif message.get("id") == 400:
            assert message["result"]["outcome"]["outcome"] == "cancelled"
            for part in ("received ", str(turns)):
                emit(method="session/update", params=dict(sessionId="demo", update=dict(
                    sessionUpdate="agent_message_chunk", content=dict(type="text", text=part))))
            emit(id=request, result=dict(stopReason="end_turn"))


def check(folder):
    project = folder / "demo"
    project.mkdir()
    (project / "AGENTS.md").write_text("This project uses a synthetic policy")
    cli = ["target/debug/memora", "--db", folder / "test.db",
           "--home", folder, "--project", project]
    subprocess.check_output([*cli, "scan"])
    memory = json.loads(subprocess.check_output([*cli, "inbox"]))[0]["id"]
    command = f'"{sys.executable}" "{Path(__file__).resolve()}" agent'
    server = subprocess.Popen([*cli, "web"], stdout=subprocess.PIPE, text=True,
                              env=dict(os.environ, MEMORA_ACP_AGENT=command))
    try:
        origin, key = server.stdout.readline().strip().split("/#")

        def chat(action="read", expected=200, **extra):
            conn = http.client.HTTPConnection("127.0.0.1", int(origin.split(":")[-1]), timeout=5)
            conn.request("POST", "/api", json.dumps(dict(op="chat", action=dict(type=action, **extra))),
                         {"Origin": origin, "X-Memora": key, "Content-Type": "application/json"})
            response = conn.getresponse()
            assert response.status == expected
            return json.loads(response.read()).get("chat")

        chat("ask", 422, question="hello", reference=memory)
        for scope in ("personal","recall","timeline","conflicts"):
            chat("ask",422,question="hello",scope=scope)
        for i in (1, 2):
            state = chat("ask", question="hello")
            deadline = time.monotonic() + 8
            while state["running"] and time.monotonic() < deadline:
                time.sleep(.05)
                state = chat()
            assert not state["running"] and not state["error"], state
            assert state["messages"][-1]["answer"] == f"received {i}"
            assert state["messages"][-1]["tools"]["1"]==["Test","failed"]
        chat("configure",422,model=True,value="invalid")
        for model,value in [(False,"plan"),(True,"large")]:
            state=chat("configure",model=model,value=value)
            deadline=time.monotonic()+5
            while state["configuring"] and time.monotonic()<deadline:
                time.sleep(.05)
                state=chat()
            assert not state["configuring"] and not state["error"]
            assert (state["model"]["currentValue"] if model else state["modes"]["currentModeId"])==value
        assert not chat("clear")["messages"]
    finally:
        server.terminate()
        server.wait(timeout=5)


if __name__ == "__main__":
    if sys.argv[1:] == ["agent"]:
        agent()
    else:
        with tempfile.TemporaryDirectory() as root:
            check(Path(root))
        print("ACP session, streamed messages, permission denial and attachment isolation passed")
