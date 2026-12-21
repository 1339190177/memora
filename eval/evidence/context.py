"""Project only delivered source lines, preserving order and duplicates."""
import json
import os
import re
from pathlib import Path

import tiktoken
from tiktoken.load import load_tiktoken_bpe

MODEL = Path.home() / ".omlx/models/mlx-community/Qwen4-35B-A3B-oQ4e-mtp"
PATTERN = (r"(?i:'s|'t|'re|'ve|'m|'ll|'d)"
           r"|[^\r\n\p{L}\p{N}]?[\p{L}\p{M}]+|\p{N}"
           r"| ?[^\s\p{L}\p{M}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+(?!\S)|\s+")
if os.environ.get("MEMORA_EVAL_TOKENIZER") == "cl100k_base":
    ENC = tiktoken.get_encoding("cl100k_base")
else:
    ENC = tiktoken.Encoding("budget", pat_str=PATTERN, special_tokens={},
                            mergeable_ranks=load_tiktoken_bpe(str(MODEL / "tiktoken.model")))


def tokens(s):
    return ENC.encode_ordinary(s)


def clip(s, cap):
    ids = tokens(s)
    if len(ids) <= cap:
        return s
    return ENC.decode(ids[:cap], errors="ignore").rpartition("\n")[0]


def raw(engine, key):
    return json.loads(Path("raw", engine + key + ".json").read_text())


def lines(text):
    path = ""
    for line in text.splitlines():
        if line.startswith("Path: "):
            path = line[6:].strip()
        elif path and (match := re.match(r"^ *(\d+)\t(.*)$", line)):
            yield path, int(match[1]), match[2]


def excerpts(engine, body):
    if engine == "auggie":
        yield from lines(body)
    else:
        for hit in json.loads(body)["hits"]:
            if hit.get("snippet"):
                for n, line in enumerate(hit["snippet"].splitlines(), hit["snippet_start"]):
                    yield hit["path"], n, line


def render(rows):
    last = None
    out = []
    for path, n, line in rows:
        if last != (path, n - 1):
            out.append("Path: " + path)
        last = path, n
        out.append(f"{n}\t{line}")
    return "\n".join(out)
