"""Collect from checkouts outside the repository, using the existing MCP and QA harness."""
import csv
import hashlib
from pathlib import Path
import sys

here = Path(__file__).resolve().parent
sys.path.insert(0, str(here.parent / "cross"))
import measure

repo = "arrow"
measure.TREES = {"arrow": "378449bfd076ccea0557a49fc97f300cbe90383d"}
path = here / "tasks.tsv"
digest = "1bb7b93b8bd1c6eb8720c8662ec3625cead063636ec2c2bcd056e6451748da63"
if "--chartify" in sys.argv:
    sys.argv.remove("--chartify")
    repo = "chartify"
    measure.TREES = {"chartify": "3cf305ccd08c94816410d841f5de970008a5ab27"}
    path = here / "chartify.tsv"
    digest = "09f0668164309a6b373e8ac6ef3199523f601f2c14111ecbfd8ec41c128c656d"
assert hashlib.sha256(path.read_bytes()).hexdigest() == digest
with path.open(encoding="utf-8") as f:
    measure.tasks = {t["key"]: dict(t, repo=repo, question=(
        f"In test {t['test']}, what is the last identifier on the left of the first assert comparison "
        "(for a call give the method, not its arguments), and which production method is under test? "
        "Cite the first assert line and the production def line, in that order."))
        for t in csv.DictReader(f, delimiter="\t")}

if repo == "chartify":
    for t in measure.tasks.values():
        t["question"] = t["question"].replace(
            "on the left of the first assert comparison (for a call give the method, not its arguments)",
            "of the first assert predicate (use the left operand for comparisons and the outer callee for calls)")
mode, engine = sys.argv[1:]
if mode == "fetch":
    measure.fetch(engine)
elif mode in ("inspect", "answer"):
    measure.evaluate(engine, mode == "answer")
else:
    raise ValueError(mode)
