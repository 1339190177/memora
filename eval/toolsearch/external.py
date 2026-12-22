"""Evaluate the Rust BM25 candidate list against independent catalogs.

Usage: uv run --with pyarrow eval/toolsearch/external.py target/tool-retrieval
Only public metadata is indexed. No MCP server code is run.
"""
import argparse
import json
import math
import re
import subprocess
from pathlib import Path
from urllib.request import urlopen

TOOLS = "e06c38c75612b6536bd959e08cdd345894aba6a7"
QUERIES = "b8c76ad3349ff17497b6bdb28bb5b8f61a0f6445"
ARCHIVE = "9be4674d1ddf8c469e6461a27a337eeb65f76c2e"


def download(root, name, url):
    path = root / name
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        with urlopen(url, timeout=120) as response:
            path.write_bytes(response.read())
    return path


def rows(root, kind, revision):
    import pyarrow.parquet as pq
    repo = "mangopy/ToolRet-" + kind
    meta = download(root, "toolret-" + kind.lower() + "-meta.json",
                    f"https://huggingface.co/api/datasets/{repo}/revision/{revision}")
    data = json.loads(meta.read_bytes())
    assert data["sha"] == revision
    for item in data["siblings"]:
        name = item["rfilename"]
        if name.endswith(".parquet"):
            path = download(root, name, f"https://huggingface.co/datasets/{repo}/resolve/{revision}/{name}")
            yield from pq.read_table(path).to_pylist()


def toolret(root):
    # Use the full documentation string irrespective of its source-specific schema.
    docs = {r["id"]: ["", r["documentation"], "", ""] for r in rows(root, "Tools", TOOLS)}
    tasks = [(r["query"], {x["id"] for x in json.loads(r["labels"])})
             for r in rows(root, "Queries", QUERIES)]
    return docs, tasks


def archived(root):
    docs = {}
    for source in ["github", "slack", "postgres"]:
        url = f"https://raw.githubusercontent.com/modelcontextprotocol/servers-archived/{ARCHIVE}/src/{source}/index.ts"
        code = download(root, source + "-" + ARCHIVE + ".ts", url).read_text()
        fields = re.findall(r'name:\s*"([^"]+)",\s*description:\s*"([^"]+)",\s*inputSchema:', code)
        for name, desc in fields:
            docs[name] = [name, desc, "", ""]
    if len(docs) != 35:
        raise ValueError(f"Expected 35 archived tool definitions, got {len(docs)}")
    # Fixed, authored smoke checks, deliberately separate from the Memora regression.
    tasks = [
        ("look for repositories matching a topic", {"search_repositories"}),
        ("create a branch in my repository", {"create_branch"}),
        ("merge this pull request", {"merge_pull_request"}),
        ("show file contents from a repository", {"get_file_contents"}),
        ("list the workspace channels", {"slack_list_channels"}),
        ("post a new message to a channel", {"slack_post_message"}),
        ("add an emoji reaction", {"slack_add_reaction"}),
        ("get user profile information", {"slack_get_user_profile"}),
        ("execute a read only SQL query", {"query"}),
    ]
    return docs, tasks


def evaluate(docs, tasks):
    ids = list(docs)
    assert all(target and target <= docs.keys() for _, target in tasks)
    payload = "\n".join([str(len(ids)), *(json.dumps(d) for d in docs.values()),
                         *(json.dumps(query) for query, _ in tasks)]) + "\n"
    result = subprocess.run(["cargo", "run", "--locked", "--release", "--quiet", "-p",
                             "tool-retrieval", "--example", "rank"], input=payload, text=True,
                            stdout=subprocess.PIPE, check=True)
    first = hit = recall = ndcg = 0
    for (_, expected), line in zip(tasks, result.stdout.splitlines(), strict=True):
        matches = [ids[i] in expected for i in json.loads(line)]
        first += int(any(matches[:1]))
        hit += int(any(matches[:3]))
        recall += sum(matches) / len(expected)
        ideal = sum(1 / math.log2(i + 2) for i in range(min(5, len(expected))))
        ndcg += sum(v / math.log2(i + 2) for i, v in enumerate(matches[:5])) / ideal
    print(f"{len(docs)} documents, {len(tasks)} queries, first {first}, hit@3 {hit}, "
          f"macro Recall@10 {recall/len(tasks):.4f}, binary nDCG@5 {ndcg/len(tasks):.4f}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cache", type=Path)
    args = parser.parse_args()
    for suite in (archived, toolret):
        print(suite.__name__, flush=True)
        evaluate(*suite(args.cache))
