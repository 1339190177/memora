# Receiver declarations for Python completion

The earlier [whole-statement study](crosscodeeval-completion.md) removed the full line. This experiment restores the original CrossCodeEval split within the line. The masked checkout still replaces the full statement with `pass`. The retrieval query includes the visible prefix, the file path, and nearby lines. The model gets the prefix at the cursor, up to 36 preceding and 15 following lines, and verified repository snippets. The target suffix stays outside retrieval and candidate selection.

The first 16 cases come from the whole-statement study. The next 24 cases use the same frozen ordering, one case per new repository. The [holdout manifest](crosscodeeval-receivers-holdout.jsonl) pins the commits, trees, and line numbers. All 40 cases use the Python split of the dataset and the same Qwen2.5-Coder-7B-Instruct Q4_K_M model with llama.cpp build 12977. The capture uses Memora revision `df8f65b` and Auggie 1.3.1. Both receive the same queries and evidence byte cap.

## Candidate generation and selection

The parser recovers the expression before the last dot of the visible prefix. It checks imports, direct constructor assignments, parameter annotations, and simple instance fields. Absolute imports must match a module path rooted at the checkout. Relative imports use the importing file’s package path. The resolver leaves method annotations unresolved if the defining class binds the same name. It also skips other ambiguous or unsupported bindings. A resolved module or class contributes its direct declaration signatures, each checked against the masked checkout. The selector considers these signatures only if they add a source line missing from Memora's original evidence.

One arm packs signatures before Memora's ranked lines. The other keeps the first uninterrupted span of Memora evidence, then packs signatures and refills from the original ranking. Both charge the rendered bytes of every source line and its path header. They use the same signature candidates and differ in what evidence they give priority.

The suffix metric compares the generated first line after restoring its known prefix, ignoring trailing whitespace. AST comparison on that line yields the same counts in these runs. Full-output AST match counts cases where generation supplies exactly the expected statement. The signature metric checks whether the resolved owner has a unique direct declaration whose name matches the hidden member and whether its full signature is present in the packed evidence. It measures a verified declaration with the expected name. Runtime dispatch, inheritance, and re-exports are outside this evaluator's binding model.

## Results

| Sample and budget | None | Memora | Signatures first | Signatures after the lead | Auggie |
| --- | ---: | ---: | ---: | ---: | ---: |
| Original 16, 4,096 bytes | 3/16 | 7/16 | 7/16 | 7/16 | 5/16 |
| Holdout 24, 4,096 bytes | 5/24 | 11/24 | 10/24 | 13/24 | 9/24 |
| Holdout 24, 2,048 bytes | — | 7/24 | — | 9/24 | — |

The resolver found cross-file owners in 5/16 original cases and 14/24 holdout cases. The expected name had a unique direct declaration in 2 original cases and 11 holdout cases. Keeping the lead increased its signature coverage from 1 to 2 on the original set, from 4 to 11 in the 4 KB holdout, and from 3 to 9 in the 2 KB holdout.

At 4 KB, keeping the lead added exact suffixes on holdout cases `project_cc_python/1402` and `project_cc_python/2787` with no losses. It changed the evidence in 12 holdout cases. Signatures first gained `1402` and lost `6851` and `6253`. At 2 KB, keeping the lead gained `1402` and `6995` with no losses and changed the evidence in 10 cases. Holding the lead yielded 8/24 full-output matches at each cap. Memora had 8/24 at 4 KB and 7/24 at 2 KB. The 2 KB replay uses the same wide retrieval captures with a smaller packing budget.

At 4 KB, the original Memora retrieval gained three suffix matches relative to Auggie and lost one. The variant that keeps the lead gained five and lost one. Auggie's unique match was `project_cc_python/25`. All 210 model requests ran within the 4,096-token context window.

The holdout has one task per repository. Two paired improvements per cap give a small sample of successful changes. The 2 KB replay followed the 4 KB run and reused the same cases. The resolver examines syntax and local bindings in a masked checkout. It does not discover additional import roots from packaging or environment configuration. Integrating it with live editor buffers would need a source freshness check and an explicit cursor position.

- [Original cases by arm](crosscodeeval-receivers.tsv)
- [Holdout cases by arm at 4 KB](crosscodeeval-receivers-holdout.tsv)
- [Holdout cases by arm at 2 KB](crosscodeeval-receivers-2k.tsv)

## Reproduce

Use the dataset archive and binary pinned in the [whole-statement study](crosscodeeval-completion.md) and the model files and server setup in the [RepoEval usage study](completion-usage.md). Run the following from this directory. For the original 16, set `case_file=crosscodeeval-cases.jsonl` and omit `--reuse-identical` when generating. The holdout generation can reuse outputs of byte-identical prompts within one case. Regenerate any earlier outputs before reporting. The score command checks that each generation was made with the current evidence text.

```sh
trial=/tmp/memora-receivers
case_file=crosscodeeval-receivers-holdout.jsonl
python3 crosscodeeval_freeze.py --frozen "$case_file" --snapshots "$trial/snapshots"
for provider in memora auggie; do
  python3 crosscodeeval_prefix.py --provider "$provider" --dataset /path/to/crosscodeeval_data.tar.xz \
    --cases "$case_file" --snapshots "$trial/snapshots" --masked "$trial/masked" \
    --work "$trial/work" --binary /path/to/memora > "$trial/$provider.jsonl" || exit
done
python3 crosscodeeval_receivers.py prepare --memora "$trial/memora.jsonl" \
  --auggie "$trial/auggie.jsonl" --masked "$trial/masked" > "$trial/inputs.jsonl"
python3 completion_usage.py generate --fim --reuse-identical --captures "$trial/inputs.jsonl" \
  --url http://127.0.0.1:19643 > "$trial/fim.jsonl"
python3 crosscodeeval_receivers.py report --inputs "$trial/inputs.jsonl" --outputs "$trial/fim.jsonl"
python3 crosscodeeval_receivers.py prepare --cap 2048 --arms memora receiver_after_lead \
  --memora "$trial/memora.jsonl" --masked "$trial/masked" > "$trial/inputs-2k.jsonl"
python3 completion_usage.py generate --fim --reuse-identical --captures "$trial/inputs-2k.jsonl" \
  --url http://127.0.0.1:19643 > "$trial/fim-2k.jsonl"
python3 crosscodeeval_receivers.py report --inputs "$trial/inputs-2k.jsonl" --outputs "$trial/fim-2k.jsonl"
```
