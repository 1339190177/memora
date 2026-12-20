"""Replay fixed read paths in an isolated synthetic project, without a model."""
import csv
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from bench import client, lookup


def call(send, name, **arguments):
    result = send("tools/call", dict(name=name, arguments=arguments))
    if result.get("isError"):
        raise ValueError((name, result))
    return json.loads(result["content"][0]["text"])


def seed(binary, root):
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    (root / "README.md").write_text("# Delivery\n\nParcel routing uses the Amber queue for domestic shipments.\n")
    subprocess.run(["git", "add", "README.md"], cwd=root, check=True)
    with client(binary, "default", fixture=root, flags=["--agent", "codex"]) as send:
        def setup(name, **args):
            lookup(send, dict(query=name))
            return call(send, name, **args)

        for topic, content in [
            ("parcel", "Route domestic parcels to the Amber queue."),
            ("cache", "Cache retention is 37 hours."),
            ("retry", "Retry parcel delivery at most 4 times."),
        ]:
            key = setup("memory.store", kind="decision", topic=topic, content=content)
            subprocess.run([binary, "--project", root, "--db", root / "db", "--home", root / "home",
                            "review", str(key), "approve"], check=True, stdout=subprocess.DEVNULL)
        setup("checkpoint.record", intent="Validate amber routing before rollout",
              sessions=["demo-session"], files=["src/parcel.rs"])
        setup("session_handoff.create", source_session_id="demo-session", source_agent_id="cursor",
              source_runtime="cursor-cloud", objective="Verify parcel checkout", summary="Domestic lane is ready",
              pending_steps=["Run canary in Delft"], changed_files=["src/parcel.rs"],
              source_sequence=3, idempotency_key="demo-one")
        setup("handoff.prepare", work_item=dict(title="Review shipping labels", goal="Check parcel barcode margins",
              acceptance_criteria=["quiet zone is 5 mm"]), reason="agent_switch",
              target=dict(agent="codex", role="implementer"),
              source_session=dict(provider="claude_code", native_session_id="demo-session"),
              progress=dict(next_steps=["Inspect label spacing"]),
              context_request=dict(query="parcel", include_memory=True, budget_bytes=8192))
        setup("knowledge.build")


def seed_media(binary, root):
    """Separate authors, a different domain and an unapproved distractor."""
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    for index, (agent, topic, content) in enumerate([
        ("atlas", "archive", "Archive finished assets in the Cobalt bucket."),
        ("nova", "resize", "Resize thumbnail previews to 640 pixels wide."),
        ("lumen", "encode", "Encode video using AV1."),
        ("iris", "purge", "Delete originals after 19 days."),
        ("temp", "draft", "Draft thumbnail width is 320 pixels."),
    ], 1):
        with client(binary, "default", fixture=root, flags=["--agent", agent],
                    pins=["memory.store"]) as send:
            key = call(send, "memory.store", kind="decision", topic=topic, content=content)
            assert key == index
        if agent != "temp":
            subprocess.run([binary, "--project", root, "--db", root / "db", "--home", root / "home",
                            "review", str(key), "approve"], check=True, stdout=subprocess.DEVNULL)
    with client(binary, "default", fixture=root, pins=["knowledge.build"]) as send:
        call(send, "knowledge.build")


def replay(send, target, query, key):
    visible = {t["name"] for t in send("tools/list", {})["tools"]}

    def read(name, **args):
        if name not in visible:
            raise ValueError((query, name, visible))
        return call(send, name, **args)

    if target == "knowledge.inspect":
        node = read("knowledge.query", query=key)[0]
        return read(target, id=node["id"])
    if target == "checkpoint.show":
        return read(target, id=read("checkpoint.list")[0]["id"])
    if target == "handoff.get":
        return read(target, handoff_id=read("handoff.list")[0]["id"])
    if target == "session_handoff.get":
        ident = key if key != "-" else read("session_handoff.list")[0]["id"]
        return read(target, id=str(ident))
    if target == "memory.recall":
        return read(target, task=key)["text"]
    if target in {"memory.search", "knowledge.query", "knowledge.recall"}:
        return [read(target, query=part) for part in key.split("|")]
    if target in {"memory.list", "checkpoint.list", "handoff.list", "session_handoff.list"}:
        return read(target)
    raise ValueError(target)


def main(binary):
    with Path(__file__).with_name("workflow-questions.tsv").open() as f:
        rows = list(csv.DictReader(f, delimiter="\t"))
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        seed(binary, root)
        for row in rows:
            flags = ["--agent", "codex", "--tool-task", row["query"], "--tool-feedback", "--tool-window", "8"]
            with client(binary, "default", fixture=root, flags=flags) as send:
                result = replay(send, row["target"], row["query"], row["fixture_key"])
                if row["fixture_key"] == "count":
                    result = len(result)
                text = json.dumps(result, ensure_ascii=False).lower()
                if not all(anchor.lower() in text for anchor in row["anchor"].split("|")):
                    raise ValueError((row, result))
    print(f"{len(rows)} workflow paths passed")


if __name__ == "__main__":
    main(sys.argv[1])
