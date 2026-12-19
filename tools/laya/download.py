"""Fetch just the R2 data files. Do not load remote Python code."""

from hashlib import sha256
from pathlib import Path
from shutil import copyfileobj
from tempfile import NamedTemporaryFile
from urllib.request import urlopen

REV = "831fa8321213ab66a8085d39f0014c5f9f8b5f91"
MANIFEST = "f5d20914a7b4ff44eedbb95418ac1fa07af128c576a59607e97dc7fdb570a623"
ROOT = Path.home() / ".cache" / "memora" / "laya-code-r2" / REV


def digest(path):
    h = sha256()
    with path.open("rb") as f:
        for data in iter(lambda: f.read(1024 * 1024), b""):
            h.update(data)
    return h.hexdigest()


def fetch(name, checksum=None):
    target = ROOT / name
    target.parent.mkdir(parents=True, exist_ok=True)
    if target.exists() and (not checksum or digest(target) == checksum):
        return target
    with NamedTemporaryFile(dir=target.parent, delete=False) as tmp:
        path = Path(tmp.name)
    try:
        url = f"https://huggingface.co/tindang/laya-code/resolve/{REV}/{name}"
        with urlopen(url, timeout=90) as src, path.open("wb") as dst:
            copyfileobj(src, dst)
        if checksum and digest(path) != checksum:
            raise ValueError(f"Checksum mismatch for {name}")
        path.replace(target)
    finally:
        path.unlink(missing_ok=True)
    return target


if __name__ == "__main__":
    manifest = fetch("MANIFEST.sha256", MANIFEST)
    hashes = {
        name: h for h, name in (s.split() for s in manifest.read_text().splitlines())
    }
    for name in ("LICENSE", "NOTICE", "README.md"):
        fetch(name)
    for name in (
        "encoder/config.json",
        "rl_agent_config.json",
        "model.safetensors",
        "tokenizer/tokenizer.json",
        "tokenizer/tokenizer_config.json",
    ):
        fetch(name, hashes[name])
    print(ROOT)
