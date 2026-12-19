#!/usr/bin/env bash
# Run from the Memora root with absolute paths. RAW contains local traces and
# must not be checked in. OUT is where the sanitized TSVs should go.
set -euo pipefail
: "${BEFORE:?baseline binary}" "${AFTER:?candidate binary}" "${PERO:?local repository}"
: "${MODEL:?GGUF}" "${SERVER:?llama-server}" "${MEMORA_MT_PYTHON:?translator interpreter}"
: "${MEMORA_MT_ZH_EN:?local OPUS-MT directory}" "${RAW:?private output directory}" "${OUT:?report directory}"
mkdir -p "$RAW" "$OUT"
export MEMORA_INDEX_PROFILE=1 MEMORA_INDEX_ROUTE=adaptive MEMORA_INDEX_MATRIX=1
export MEMORA_MT_PYTHON MEMORA_MT_ZH_EN
unset MEMORA_INDEX_CPU_THREADS
for run in after-0 before-0 before-1 after-1 after-cold before-cold before-2 after-2 after-3 before-3; do
    binary=$BEFORE
    if [[ $run == after-* ]]; then binary=$AFTER; fi
    flags=()
    app=eval/indexing/bench.py
    if [[ $run != *-cold ]]; then
        app=eval/indexing/schedule.py
        flags=(--rotation "${run##*-}" --policy adaptive --worktrees --bilingual)
    fi
    echo "$run"
    python3 "$app" --binary "$binary" --source "$PERO" --server "$SERVER" --model "$MODEL" \
        ${flags[@]+"${flags[@]}"} >"$RAW/$run.jsonl" 2>"$RAW/$run.trace"
done
args=(--before "$BEFORE" --after "$AFTER" --source "$PERO" --out "$OUT")
python3 eval/indexing/combined.py --before "$RAW"/before-{0,1,2,3}.jsonl \
    --after "$RAW"/after-{0,1,2,3}.jsonl --cold "$RAW"/{before,after}-cold.jsonl --out "$OUT"
python3 eval/indexing/cold_probes.py "${args[@]}" --server "$SERVER" --model "$MODEL" \
    --cold "$RAW"/{before,after}-cold.jsonl 2>"$RAW/cold.trace"
unset MEMORA_INDEX_PROFILE
python3 eval/indexing/storage_check.py "${args[@]}"
python3 eval/indexing/structure_check.py "${args[@]}"
# Lexical 1/2/4 worktree timings do not start a model. They complement the
# paired workbench numbers when SERVER/MODEL are reserved for hybrid runs.
if [[ -n ${LEXICAL_OUT:-} ]]; then
    mkdir -p "$LEXICAL_OUT"
    for trees in 1 2 4; do
        python3 eval/indexing/lexical_bench.py --binary "$AFTER" --source "$PERO" \
            --trees "$trees" --out "$LEXICAL_OUT/after-$trees.json"
        python3 eval/indexing/lexical_bench.py --binary "$BEFORE" --source "$PERO" \
            --trees "$trees" --out "$LEXICAL_OUT/before-$trees.json"
    done
fi
