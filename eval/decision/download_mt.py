"""Explicitly fetch and verify the five data files used for offline translation."""

import hashlib
import shutil
import tempfile
import urllib.request
from pathlib import Path

REVISION = "05d8fc158397bae0c65b8d46c858b6c18e094c12"
REPO = "https://huggingface.co/gaudi/opus-mt-zh-en-ctranslate2"
FILES = {
    "config.json": "ce02c0c0d02f285d2ff34c80b0867ccb5c4a3b250a275e6d1d2884f5499a6e46",
    "shared_vocabulary.json": "acbf13516c56af2bb78ebdb770c2e4648fd8232ddd17af75298119cbfa7ee33d",
    "source.spm": "e27a3a1b539f4959ec72ea60e453f49156289f95d4e6000b29332efc45616203",
    "target.spm": "6a881f4717cd7265f53fea54fd3dc689c767c05338fac7a4590f3088cb2d7855",
    "model.bin": "a188bc45bce24635a1eb0cc42ad0b43afdad806b86af9beb3065bba11f3b212c",
}


def verify(path, digest):
    with path.open("rb") as src:
        if hashlib.file_digest(src, "sha256").hexdigest() != digest:
            raise ValueError(f"Unexpected SHA-256 for {path}")


def install(folder):
    folder.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        for name, digest in FILES.items():
            target = folder / name
            if target.exists():
                verify(target, digest)
            else:
                url = f"{REPO}/resolve/{REVISION}/{name}"
                part = Path(tmp) / name
                with urllib.request.urlopen(url, timeout=120) as src, part.open("xb") as dst:
                    shutil.copyfileobj(src, dst)
                verify(part, digest)
                part.rename(target)
            print("verified", target)


if __name__ == "__main__":
    install(Path.home() / ".cache/memora/mt")
