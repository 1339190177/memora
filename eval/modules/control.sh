#!/usr/bin/env bash
# Freeze the purpose route, directory weights and all baseline signals.
# Suppress only the second FTS query and its additional vocabulary.
set -eu
cd "$(dirname "$0")/../.."
out=$(cd "${1:?supply an existing scratch folder}" && pwd)
scratch=$(mktemp -d "$out/control.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
cp -R Cargo.lock Cargo.toml src crates web "$scratch/"
python3 - "$scratch/crates/code/src/search/routing.rs" <<'PY'
from pathlib import Path
import sys

path = Path(sys.argv[1])
src = path.read_text()
line = "        Ok(routes)"
assert src.count(line) == 1
path.write_text(src.replace(line, "        routes.expansion.clear();\n" + line))
PY
cargo build --locked --release --manifest-path "$scratch/Cargo.toml" --target-dir "$out/target"
cp "$out/target/release/memora" "$out/no-feedback"
