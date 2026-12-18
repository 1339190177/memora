"""Optional verification from the dedicated llama-server log, no prompt content."""
import argparse
import csv
from pathlib import Path
import re

from index import read


def collect(folder, log, skip):
    times = []
    pattern = re.compile(r"(prompt eval|total) time\s*=\s*([.\d]+) ms /\s*(\d+) tokens")
    for stage, ms, tokens in pattern.findall(log.read_text()):
        if stage == "prompt eval":
            times.append([int(tokens), float(ms)])
        else:
            assert len(times[-1]) == 2
            times[-1].append(float(ms))
    requests = [r for group in ("paths", "blind") for r in read(folder / f"{group}.tsv")
                if r["decision"] == "selected"]
    rows = []
    for r, (tokens, prompt, total) in zip(requests, times[skip:], strict=True):
        assert 0 < prompt <= total <= float(r["ms"]) + 1, (r["group"], r["id"], total)
        rows.append([r["group"], r["id"], r["provider"], tokens, prompt, total])
    with (folder / "timing.tsv").open("w") as f:
        out = csv.writer(f, delimiter="\t", lineterminator="\n")
        out.writerow("group id provider tokens prefill_ms server_ms".split())
        out.writerows(rows)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("out", type=Path)
    ap.add_argument("log", type=Path)
    ap.add_argument("--skip-leading", type=int, default=0)
    args = ap.parse_args()
    collect(args.out, args.log, args.skip_leading)
