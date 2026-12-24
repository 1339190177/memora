# RepoEval completion pilot with masked source

Four existing API completion items from Fortuna, Vizier, Nerfstudio and ACE were used to test the measurement pipeline. Each snapshot has a single commit with the withheld statement replaced by an indented `pass` before either retrieval provider indexes it. The query includes the function, path and surrounding lines. Both retrieval arms verify excerpt lines against the masked checkout, remove lines already in the prompt and cap the same numbered source format at 4,096 bytes. Memora uses a 16 KB native page before the common cap. Auggie uses its full retrieval stream before the common cap.

For each case, the same Qwen2.5-Coder-1.5B-Instruct Q4_K_M model receives the incomplete file window and one of four evidence choices. The diagnostic arm uses the complete annotated callee. Neither the excerpt text nor the shared window contained a verbatim match for any of the four withheld statements. The score is exact Python AST equality for the generated fragment. It does not execute the code or credit alternative implementations.

| Evidence supplied | Complete callee | Chat exact | Fill-in-the-middle exact |
| --- | ---: | ---: | ---: |
| None | 0/4 | 0/4 | 0/4 |
| Memora | 1/4 | 0/4 | 0/4 |
| Auggie | 0/4 | 0/4 | 1/4 |
| Annotated callee | 4/4 | 0/4 | 0/4 |

Auggie supplied nearby tests from ACE for the one exact completion. The annotated callee arm supplied the API definition and generated a different numeric argument. The result motivates a held-out completion suite with positive controls for the needed usage evidence as well as API definitions. The small model and four cases provide limited resolution for ranking changes.

[Per-case results](completion-pilot.tsv)

## Reproduce

Use the pinned RepoEval archive and frozen Python snapshots from the [dependency evaluation](README.md), Auggie 1.3.1 and the Memora `df8f65b` binary. The model file is `qwen2.5-coder-1.5b-instruct-q4_k_m.gguf` with SHA-256 `cc324af070c2ecbfd324a30884d2f951a7ff756aba85cb811a6ec436933bb046`. The pilot ran with llama.cpp build 12977, a 4,096-token context and 128-token generation cap. Use a fresh working directory. Keep the source-containing captures and generated outputs local.

```sh
python3.12 completion_pilot.py capture --snapshots /path/to/repoeval-snapshots --cases cases.jsonl --dataset /path/to/datasets.zip --work /tmp/completion-pilot --binary /path/to/memora > /tmp/completion-inputs.jsonl
llama-server --host 127.0.0.1 --port 19642 --model /path/to/qwen2.5-coder-1.5b-instruct-q4_k_m.gguf --ctx-size 4096 --threads 3 --parallel 1
python3.12 completion_pilot.py generate --captures /tmp/completion-inputs.jsonl --url http://127.0.0.1:19642 > /tmp/completion-chat.jsonl
python3.12 completion_pilot.py generate --fim --captures /tmp/completion-inputs.jsonl --url http://127.0.0.1:19642 > /tmp/completion-fim.jsonl
```
