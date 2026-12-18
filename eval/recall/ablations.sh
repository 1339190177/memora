#!/usr/bin/env bash
# Build two single-change controls in a disposable copy of the current sources.
set -eu
cd "$(dirname "$0")/../.."
out=$(cd "${1:?supply an existing scratch folder}" && pwd)
scratch=$(mktemp -d "$out/controls.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
cp -R Cargo.lock Cargo.toml src crates web "$scratch/"
for arm in no-imports no-files; do
    cp crates/code/src/search.rs "$scratch/crates/code/src/"
    cp crates/code/src/search/recall.rs "$scratch/crates/code/src/search/"
    python3 - "$scratch/crates/code/src" "$arm" <<'PY'
import sys
from pathlib import Path
root = Path(sys.argv[1])
if sys.argv[2] == "no-imports":
    path = root / "search.rs"
    edits = ["self.expand_importers(id, &path, score, scores, verified)?;"]
else:
    path = root / "search/recall.rs"
    edits = ["self.named_files(task, scores)?;", "c.score += 0.08 * files[&file].iter().sum::<f32>();"]
src = path.read_text()
for line in edits:
    if src.count(line) != 1:
        raise ValueError(f"Cannot isolate {line}")
    src = src.replace(line, "")
path.write_text(src)
PY
    cargo build --locked --release --manifest-path "$scratch/Cargo.toml" --target-dir "$scratch/target"
    cp "$scratch/target/release/memora" "$out/$arm"
done
