"""Recompute v3 from the frozen v2 baseline and new paired rankings."""

import hashlib
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from recall.compare_runs import MODELS, REPOS, main, questions, rows

HASHES = {
    "pero": "acf85f5334f294c4127a920081ddd3cc7b3db79b9192052117f7d37cb0b44017",
    "entrix": "c9bea511822673475f7d4bcdc87733146fa49b09b57a3614d646647a09324329",
}


def cases(repo, split):
    old = questions(repo, HERE.parent / "recall" / f"{repo}.tsv")
    if split == "dev":
        return old
    path = HERE / f"{repo}.tsv"
    if hashlib.sha256(path.read_bytes()).hexdigest() != HASHES[repo]:
        raise ValueError("Frozen cases changed")
    new = questions(repo, path)
    used = {(r["path"], r["symbol"]) for r in old + questions(repo)}
    for r in new:
        target = (r["path"], r["symbol"])
        if target in used:
            raise ValueError(f"Repeated target in {repo}: {target}")
        used.add(target)
    return new


def configurations(split):
    for engine in ("previous", "current"):
        for model in MODELS:
            yield engine, model
    yield "no-feedback", "none"
    yield "Augment", "mcp"


def collect(folder):
    previous = rows(HERE.parent / "recall/results.tsv")
    records = []
    for split in ("dev", "blind"):
        for repo in REPOS:
            for engine, model in configurations(split):
                if split == "dev" and engine in ("previous", "Augment"):
                    old_engine = "current" if engine == "previous" else engine
                    batch = [
                        r
                        for r in previous
                        if r["split"] == "blind"
                        and r["engine"] == old_engine
                        and r["group"] == repo
                        and r["model"] == model
                    ]
                else:
                    batch = rows(folder / f"{split}-{repo}-{engine}-{model}.tsv")
                    if engine == "Augment":
                        batch = [
                            dict(r, model="mcp", mode="mcp", status="-", picked="-")
                            for r in batch
                            if r["provider"] == "auggie"
                        ]
                for r in batch:
                    if r["group"] != repo or r["model"] != model:
                        raise ValueError("Run label mismatch")
                    for name in r["files5"].split(","):
                        path = Path(name)
                        if (
                            path.is_absolute()
                            or ".." in path.parts
                            or not (folder / repo / "source" / path).is_file()
                        ):
                            raise ValueError(f"Unknown result {name}")
                    record = {
                        k: r[k] for k in previous[0] if k not in ("split", "engine")
                    }
                    records.append(dict(split=split, engine=engine, **record))
    return records


if __name__ == "__main__":
    main(HERE, cases, configurations, collect)
