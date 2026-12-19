"""Private stdin/stdout protocol. Model files are local, never downloaded."""

import json
import sys
from pathlib import Path

import ctranslate2
import sentencepiece

root = Path(sys.argv[1])
model = ctranslate2.Translator(
    str(root), device="cpu", intra_threads=3, inter_threads=1
)
source = sentencepiece.SentencePieceProcessor(model_file=str(root / "source.spm"))
target = sentencepiece.SentencePieceProcessor(model_file=str(root / "target.spm"))
for line in sys.stdin:
    try:
        pieces = source.encode(json.loads(line), out_type=str)
        result = model.translate_batch(
            [pieces[:256] + ["</s>"]], beam_size=1, max_decoding_length=72
        )
        answer = target.decode(result[0].hypotheses[0])
    except Exception:
        answer = ""
    print(json.dumps(answer), flush=True)
