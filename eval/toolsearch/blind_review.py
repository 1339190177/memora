"""Offline only. Mask matched runs, then join separately recorded human grades."""
import argparse
from collections import defaultdict
import csv
import json
from pathlib import Path
import random
import re


def rows(path):
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def write(path, items):
    with path.open("x") as out:
        for item in items:
            print(json.dumps(item, ensure_ascii=False), file=out)


def prepare(directory, paths):
    # Use file stems only in the private mapping. Keep a new directory per review.
    directory.mkdir()
    groups = {stage: defaultdict(list) for stage in ("raw", "report")}
    runs = {}
    tasks = None
    for path in paths:
        run = path.stem
        records = rows(path)
        ids = [r["task"] for r in records]
        if not ids or len(ids) != len(set(ids)) or run in runs:
            raise ValueError("Expected unique run names and task IDs")
        if tasks is not None and ids != tasks:
            raise ValueError("Mismatched ordered tasks")
        tasks = ids
        runs[run] = records
        for i, record in enumerate(records):
            report = record.get("report", {})
            for stage, output in (("raw", record.get("answer")), ("report", report.get("markdown"))):
                groups[stage][ids[i], output or ""].append((run, i))
    rng = random.SystemRandom()
    for stage, group in groups.items():
        items = list(group.items())
        rng.shuffle(items)
        sheet = []
        for n, ((task, output), members) in enumerate(items):
            token = f"{stage}-{n}"
            sheet.append(dict(id=token, task=task, output=output))
            for run, i in members:
                runs[run][i][stage + "_id"] = token
        write(directory / f"{stage}.jsonl", sheet)
    write(directory / "private.jsonl", (dict(run=k, records=v) for k, v in runs.items()))


def words(text):
    return sum(bool(re.search(r"\w", s)) for s in re.split(r"[\s|]+", text or ""))


def join(directory):
    grades = {}
    for stage in ("raw", "report"):
        expected = {row["id"] for row in rows(directory / f"{stage}.jsonl")}
        for row in rows(directory / f"{stage}-grades.jsonl"):
            token = row["id"]
            if token not in expected or type(row["pass"]) is not bool:
                raise ValueError("Unknown or duplicate ID or invalid grade")
            expected.remove(token)
            grades[token] = int(row["pass"])
        if expected:
            raise ValueError("Missing grades")
    with (directory / "scores.tsv").open("x") as out:
        writer = csv.writer(out, delimiter="\t", lineterminator="\n")
        writer.writerow("run task raw report raw_words report_words calls errors skipped projected seconds".split())
        for run in rows(directory / "private.jsonl"):
            for r in run["records"]:
                writer.writerow([run["run"], r["task"], grades[r["raw_id"]], grades[r["report_id"]],
                                 words(r.get("answer")), words(r.get("report", {}).get("markdown")),
                                 len(r["calls"]), sum(c["error"] for c in r["calls"]),
                                 len(r.get("skipped", [])), int(r.get("source_view", False)),
                                 r.get("seconds", "")])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("runs", type=Path, nargs="*",
                        help="Ordered JSONL inputs. Omit to join completed grade sheets.")
    args = parser.parse_args()
    if args.runs:
        prepare(args.directory, args.runs)
    else:
        join(args.directory)
