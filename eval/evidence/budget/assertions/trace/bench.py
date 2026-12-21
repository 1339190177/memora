"""Collect from checkouts outside the repository, using the existing MCP and QA harness."""
import csv
import hashlib
from pathlib import Path
import sys

here = Path(__file__).resolve().parent
sys.path.insert(0, str(here.parent / "cross"))
import measure

measure.TREES = {"arrow": "378449bfd076ccea0557a49fc97f300cbe90383d"}
path = here / "tasks.tsv"
assert hashlib.sha256(path.read_bytes()).hexdigest() == "1bb7b93b8bd1c6eb8720c8662ec3625cead063636ec2c2bcd056e6451748da63"
with path.open() as f:
    measure.tasks = {t["key"]: dict(t, repo="arrow", question=(
        f"In test {t['test']}, what is the last identifier on the left of the first assert comparison "
        "(for a call give the method, not its arguments), and which production method is under test? "
        "Cite the first assert line and the production def line, in that order."))
        for t in csv.DictReader(f, delimiter="\t")}

mode, engine = sys.argv[1:]
if mode == "fetch":
    measure.fetch(engine)
elif mode in ("inspect", "answer"):
    measure.evaluate(engine, mode == "answer")
else:
    raise ValueError(mode)
