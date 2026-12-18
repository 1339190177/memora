"""Send only locked questions to a source-only Auggie MCP workspace."""
import csv
import hashlib
from pathlib import Path
import sys
import tempfile

from sample import compare, HERE


def paths(i, result, ms):
    if i == 0:
        for block in result.get("content", []):
            print(block.keys(), block.get("text", "")[:400], file=sys.stderr)
    yield next(compare.augment_rows(i, result, ms))


if __name__ == "__main__":
    cases = HERE / "cases.tsv"
    if hashlib.sha256(cases.read_bytes()).hexdigest() != "17c8c6e2b00d5a97d07d2a754d48212d4aac2885a32fac5cc13f3072a68bf50d":
        sys.exit("Unrecognized questions")
    with cases.open() as f:
        compare.CASES = [dict(r, group="blind") for r in csv.DictReader(f, delimiter="\t")]
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow("provider group id file_rank5 symbol_rank12 links5 ms files5".split())
    with tempfile.TemporaryDirectory() as folder:
        repo = compare.snapshot(Path(folder).resolve(), source_only=True)
        for row in compare.augment(repo, parse=paths):
            out.writerow(row)
            sys.stdout.flush()
