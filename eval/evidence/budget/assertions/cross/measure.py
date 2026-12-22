"""Run in a private directory with public packages in sources/ and projects/."""
import csv
import hashlib
import json
from pathlib import Path
import random
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from run import capture, collect, prepare, replay, CAPS

TREES = {
    "walkdir-2.5.0": "990a196a27a36446bceee18400d89c8aeec25b7b",
    "csv-1.4.0": "9972963fa3ae6bad23b45fb4ad5202b4cfd2a193",
    "semver-1.0.28": "b7461c419ca4533849becce2552a9b83127ee01c",
}
CASES = HERE / "cases.tsv"
DIGEST = "4cba2f4438adbdc4a8b16dbb08e71b544b75c34e08be8734acd22b5152eabe58"
if "--multilang" in sys.argv or "--holdout" in sys.argv:
    CASES = HERE.parent / "multilang" / "cases.tsv"
    DIGEST = "95f666ab59cedd1b196ced238247554efec06115dc4be73ba9f18fddb1e212c7"
    TREES = {
        "chi": "61dce146c261d690b4170a94a6495c59a76a0265",
        "flask": "29bd3ef8420dce3b374185783edd3e5dcb9a8407",
        "ky": "b7c994bfeaf54e166345d542c06889b81b3b9ef4",
    }
    if "--holdout" in sys.argv:
        CASES = CASES.with_name("holdout.tsv")
        DIGEST = "f6dd82e0a3f7baaafa5795e282aed4d658953f66e1b4a8a5773c16bfb0518c78"
assert hashlib.sha256(CASES.read_bytes()).hexdigest() == DIGEST
with CASES.open(encoding="utf-8") as f:
    tasks = {t["id"] + lang: dict(t, key=t["id"] + lang, question=t[lang])
             for t in csv.DictReader(f, delimiter="\t") for lang in ("en", "zh")}


def check(repo, path):
    def git(*args):
        return subprocess.check_output(["git", "-C", path, *args], text=True).strip()
    assert git("rev-parse", "HEAD^{tree}") == TREES[repo]
    assert not git("status", "--porcelain", "--ignored")


def fetch(name):
    Path("budget/raw").mkdir(parents=True, exist_ok=True)
    capture.check = check
    for repo in TREES:
        batch = [t for t in tasks.values() if t["repo"] == repo]
        if name == "auggie":
            pending = [t for t in batch if not capture.dest(name, t).exists()]
            if pending:
                capture.capture(name, repo, pending)
        else:
            collect(name, name, repo, batch)


if __name__ == "__main__" and sys.argv[1] == "fetch":
    fetch(sys.argv[2])


def evaluate(name, answer):
    records, jobs = {}, []
    for repo in TREES:
        root = Path("sources", repo)
        check(repo, root)
        files = {str(p.relative_to(root)): p.read_text(encoding="utf-8", errors="replace").splitlines()
                 for p in root.rglob("*") if p.is_file() and ".git" not in p.parts}
        for t in tasks.values():
            if t["repo"] != repo:
                continue
            for cap in CAPS:
                key = f"{name}-{t['key']}-{cap}"
                prompt, record = prepare(name, t, cap, files)
                records[key] = record
                jobs.append((key, prompt))
                coords = {f"{p}:{n}" for p, a, b in record["spans"] for n in range(a, b+1)}
                hits = "".join(str(int(loc in coords)) for loc in t["refs"].split())
                print(key, hits, len(record["spans"]), record["tokens"], flush=True)
    if answer:
        replay.agent.SYSTEM = replay.SYSTEM
        out = Path("answers")
        out.mkdir(exist_ok=True)
        random.Random(162).shuffle(jobs)
        with ThreadPoolExecutor(5) as pool:
            list(pool.map(lambda job: replay.run(job, out), jobs))
        for key, record in records.items():
            data = json.loads((out / (key + ".json")).read_text(encoding="utf-8"))
            record.update(answer=data["answer"], digest=data["digest"])
        Path(name + ("-holdout.jsonl" if "--holdout" in sys.argv else ".jsonl")).write_text("".join(
            json.dumps(r, separators=(",", ":")) + "\n" for r in records.values()), encoding="utf-8")


if __name__ == "__main__" and sys.argv[1] in ("answer", "inspect"):
    evaluate(sys.argv[2], sys.argv[1] == "answer")
