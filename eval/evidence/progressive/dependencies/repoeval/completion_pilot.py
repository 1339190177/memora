"""Four official RepoEval tasks with the completion removed before indexing."""

import argparse
import ast
from contextlib import ExitStack
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import shutil
import sys
import textwrap
import urllib.request
from zipfile import ZipFile

from capture import HERE, Memora
from score import auggie_rows, memora_rows, prefix, read, verify

ARCHIVE_ENTRY = "api_level_completion_2k_context_codex.test.jsonl"
CAP = 4096


def git(root, *args):
    return subprocess.run(["git", "-C", root, *args], check=True, stdout=subprocess.PIPE).stdout


def completion_cases(args):
    known = {row["id"]: row for row in read(args.cases) if "/snapshot-" not in row["id"]}
    with ZipFile(args.dataset) as archive, archive.open(ARCHIVE_ENTRY) as stream:
        for record in map(json.loads, stream):
            metadata = record["metadata"]
            key = metadata["task_id"]
            if key not in known:
                continue
            case = known[key]
            repo = case["repo"]
            project = args.work / "snapshots" / repo
            original = args.snapshots / repo
            path, name, _, _ = case["caller"]
            source = (original / path).read_text().splitlines(keepends=True)
            start = metadata["line_no"]
            gold = metadata["ground_truth"].rstrip()
            end = start + len(gold.splitlines())
            source_body = "".join(source[start:end]).rstrip()
            assert source_body == gold, key
            indentation = source[start][:len(source[start]) - len(source[start].lstrip())]
            masked = "".join([*source[:start], f"{indentation}pass\n", *("\n" for _ in range(start + 1, end)), *source[end:]])
            ast.parse(masked)
            if not project.exists():
                project.parent.mkdir(parents=True, exist_ok=True)
                assert not git(original, "status", "--porcelain", "--ignored"), key
                shutil.copytree(original, project, ignore=shutil.ignore_patterns(".git"))
                git(project, "init", "--quiet")
                (project / path).write_text(masked)
                git(project, "add", "--force", ".")
                git(project, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false",
                    "-c", "user.name=RepoEval", "-c", "user.email=repoeval@example.invalid",
                    "commit", "--quiet", "-m", "Mask the RepoEval completion before retrieval")
            assert (project / path).read_text() == masked and not git(project, "status", "--porcelain"), key
            assert git(project, "rev-list", "--count", "HEAD").strip() == b"1", key
            before = "".join(source[max(0, start - 35):start])
            after = "".join(source[end:end + 15])
            neighborhood = "".join([*source[max(0, start - 6):start], f"{indentation}<HOLE>\n",
                                    *source[end:end + 6]])
            request = f"Find relevant repository code to fill the missing Python statement in {name} in {path}.\n{neighborhood}"
            yield dict(id=key, path=path, project=project, name=name, start=start, end=end,
                       before=before, after=after, request=request, gold=gold, indent=indentation,
                       callee=case["callee"], tree=git(project, "rev-parse", "HEAD^{tree}").decode().strip())


def retrieve(case, args, engines):
    project = case["project"]
    query = case["request"]
    engine = engines.enter_context(Memora(args.binary, project, args.work, "0", False))
    memora = engine.task(query, 4 * CAP, None)
    yield "memora", list(memora_rows(memora["page"]))

    if args.skip_auggie:
        return
    sys.path.insert(0, str(HERE.parents[3]))
    import compare

    compare.CASES = [{"query": query}]
    def save(i, response, _ms):
        assert i == 0 and not response.get("isError"), response
        body = "\n".join(block["text"] for block in response["content"] if block["type"] == "text")
        rows = list(auggie_rows(body))
        if not rows:
            print("Auggie supplied no parseable code excerpts", repr(body[:220]), file=sys.stderr)
        yield "auggie", rows
    yield from compare.augment(project, save, require_index=True)


def context(rows, case):
    project = case["project"].resolve()
    checked = list(verify(rows, project, {}))
    if rows and not checked:
        raise ValueError(f"No source coordinates reconciled for {case['id']}")
    start, end = case["start"], case["end"]
    visible_start = max(1, start - len(case["before"].splitlines()) + 1)
    visible_end = end + len(case["after"].splitlines())
    kept = list(prefix((row for row in checked
                        if row[0] != case["path"] or not visible_start <= row[1] <= visible_end), CAP))
    path = None
    lines = []
    for p, line, text in kept:
        if p != path:
            lines.append(f"Path: {p}\n")
            path = p
        lines.append(f"{line}\t{text}\n")
    body = "".join(lines)
    assert len(body.encode()) <= CAP
    expected_file, _, start, end = case["callee"]
    target = (case["project"] / expected_file).read_text().splitlines()
    points = {n for n in range(start, end + 1) if target[n - 1].strip()}
    seen = {line for p, line, _ in kept if p == expected_file}
    return body, len(points & seen), len(points)


def capture(args):
    for case in completion_cases(args):
        # Neither retrieval request nor index receives the completion.
        with ExitStack() as engines:
            result = {"none": ("", 0, 0)}
            for name, rows in retrieve(case, args, engines):
                result[name] = context(rows, case)
                print(f"{case['id']}: {name} {len(rows)} raw source lines, "
                      f"{len(result[name][0].encode())} prompt bytes", file=sys.stderr)
            path, _, start, end = case["callee"]
            target = (case["project"] / path).read_text().splitlines()
            result["oracle"] = context([(path, line, target[line - 1]) for line in range(start, end + 1)], case)
        input_payload = {key: case[key] for key in ["id", "name", "path", "tree", "start", "end",
                                                   "before", "after", "gold", "indent", "callee"]}
        input_payload["contexts"] = result
        print(json.dumps(input_payload, ensure_ascii=False), flush=True)


def generation_prompt(case, evidence):
    return (
        "Complete the <HOLE> in Python. Replace only the missing statement, which may span several "
        "lines. Output the Python code for the missing statement and nothing else.\n\n"
        f"File {case['path']}\n{case['before']}{case['indent']}<HOLE>\n{case['after']}\n"
        f"Additional repository excerpts\n{evidence or '(none)'}"
    )


def normalize(fragment):
    return ast.dump(ast.parse(textwrap.dedent(fragment.strip("\n")).strip("\n")), include_attributes=False)


def output_fragment(message):
    text = message.strip("\n")
    if text.startswith("```") and text.endswith("```"):
        text = "\n".join(text.splitlines()[1:-1])
    return text


def generate(args):
    cases = read(args.captures)
    for i, case in enumerate(cases):
        arms = list(case["contexts"])
        prior_outputs = {}
        for arm in arms[i % len(arms):] + arms[:i % len(arms)]:
            evidence, covered, needed = case["contexts"][arm]
            if getattr(args, "reuse_identical", False) and evidence in prior_outputs:
                previous = prior_outputs[evidence]
                reused = dict(previous, provider=arm, callee_lines=covered, callee_total=needed,
                              reused_from=previous["provider"])
                print(json.dumps(reused, ensure_ascii=False), flush=True)
                continue
            if args.fim:
                comments = "".join(f"# {line}\n" for line in evidence.splitlines())
                fim = f"<|fim_prefix|>{comments}{case['before']}<|fim_suffix|>{case['after']}<|fim_middle|>"
                request = urllib.request.Request(
                    args.url + "/completion",
                    json.dumps(dict(prompt=fim, temperature=0, seed=42, n_predict=128,
                                    stop=["<|endoftext|>", "<|fim_pad|>"])).encode(),
                    {"Content-Type": "application/json"},
                )
                with urllib.request.urlopen(request, timeout=90) as response:
                    result = json.load(response)
                generated = case.get("known_prefix", "") + result["content"]
                choice = {"finish_reason": "length" if result.get("stopped_limit") or result.get("stop_type") == "limit" else "stop"}
            else:
                request = urllib.request.Request(
                    args.url + "/v1/chat/completions",
                    json.dumps(dict(messages=[dict(role="user", content=generation_prompt(case, evidence))],
                                    temperature=0, seed=42, max_tokens=128)).encode(),
                    {"Content-Type": "application/json"},
                )
                with urllib.request.urlopen(request, timeout=90) as response:
                    result = json.load(response)
                choice = result["choices"][0]
                generated = output_fragment(choice["message"]["content"])
            try:
                exact_ast = normalize(generated) == normalize(case["gold"])
                syntax = True
            except SyntaxError:
                exact_ast = syntax = False
            output = dict(id=case["id"], provider=arm, syntax=syntax, exact_ast=exact_ast,
                          evidence_bytes=len(evidence.encode()), evidence_sha256=sha256(evidence.encode()).hexdigest(),
                          callee_lines=covered,
                          callee_total=needed, model=result.get("model"), usage=result.get("usage"),
                          finish_reason=choice["finish_reason"], generated=generated)
            prior_outputs[evidence] = output
            print(json.dumps(output, ensure_ascii=False), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    retrieve_args = commands.add_parser("capture")
    for option in ("snapshots", "cases", "dataset", "work", "binary"):
        retrieve_args.add_argument("--" + option, type=Path, required=True)
    retrieve_args.add_argument("--skip-auggie", action="store_true")
    generate_args = commands.add_parser("generate")
    generate_args.add_argument("--captures", type=Path, required=True)
    generate_args.add_argument("--url", required=True)
    generate_args.add_argument("--fim", action="store_true")
    parsed = parser.parse_args()
    (capture if parsed.command == "capture" else generate)(parsed)


if __name__ == "__main__":
    main()
