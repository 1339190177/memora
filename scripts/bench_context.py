"""Local CLI latency on synthetic, unapproved messages. No personal DB or models."""
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import perf_counter


def benchmark(binary, home):
    def run(*args):
        return json.loads(subprocess.check_output([
            binary, "--home", home, "--project", home, "--db", home / "bench.db", *args]))

    sessions = home / ".codex/sessions"
    sessions.mkdir(parents=True)
    for session in range(200):
        with (sessions / f"{session}.jsonl").open("w") as stream:
            print(json.dumps(dict(type="session_meta", payload=dict(cwd=str(home)))), file=stream)
            for n in range(100):
                term = "review" if n % 50 == 0 else "regression"
                text = f"Module {session} message {n} {term} " + "foo " * 150
                payload = dict(type="message", role="user" if n % 2 else "assistant", content=text)
                print(json.dumps(dict(type="response_item", payload=payload)), file=stream)
    run("scan")

    def measure(expected, *args):
        result = run(*args)
        assert result["total"] == expected
        elapsed = []
        for _ in range(5):
            start = perf_counter()
            assert run(*args) == result
            elapsed.append((perf_counter() - start) * 1000)
        print(f"{' '.join(args):28} {expected:6} matches   {median(elapsed):6.1f} ms")
        return result

    measure(20000, "sessions")
    sparse = measure(400, "sessions", "review")
    measure(19600, "sessions", "regression")
    measure(100, "session", str(sparse["items"][0]["occurrence"]))
    assert not run("recall", "review")["selected"]


if __name__ == "__main__":
    with TemporaryDirectory() as tmp:
        benchmark(sys.argv[1] if len(sys.argv) > 1 else "target/debug/memora", Path(tmp).resolve())
