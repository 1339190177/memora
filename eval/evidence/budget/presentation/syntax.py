"""Controlled AST ablation over the original two panels. Run from capture root."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from functools import cache, partial
from hashlib import sha256
import json
import os
from pathlib import Path
import random
import re
import subprocess

import replay as base
from replay import HERE, context

ROOT = Path('budget/syntax')
RESULT = HERE / 'syntax-runs.jsonl'


@cache
def extract(path):
    lines = base.corpus('ignore')[path]
    raw = subprocess.check_output([os.environ['EVIDENCE_AST']],
                                  input='\n'.join(lines) + '\n', text=True)
    return json.loads(raw)


def words(text):
    return set(re.findall(r'[a-zA-Z_]\w{2,}', text.lower(), re.ASCII))


def annotations(rows, question):
    query = words(question)
    visible = {(p, n): line for p, n, line in rows}
    syntax, flow = [], []
    for i, (p, n, line) in enumerate(rows):
        info = extract(p)
        # Keep only values present on this visible line of a multi-line node.
        tags = [t for t in info['syntax'].get(str(n), []) if t.partition('=')[2] in line]
        links = info['bindings'].get(str(n), {})
        overlap = len(words(line) & query)
        priority = min(3, overlap) * 4 + 3 * ('assert' in line) + 2 * any(
            t.startswith(('write=', 'receiver=', 'init=')) for t in tags)
        if tags:
            syntax.append((-priority, i, ' '.join(tags)))
        for name, first in links.items():
            if name in visible.get((p, first), '') and name in line:
                flow.append((-priority, i, f'{name} from line {first}'))
    return sorted(syntax), sorted(flow)


def annotate(ranked, budget, prefix=None):
    notes = dict(prefix or {})
    spent = 0
    for _, i, note in ranked:
        suffix = '  [' + note + ']'
        cost = len(context.tokens(suffix)) + 1
        if spent + cost <= budget:
            notes[i] = notes.get(i, '') + suffix
            spent += cost
    return notes


def render(rows, notes):
    return context.render((p, n, line + notes.get(i, '')) for i, (p, n, line) in enumerate(rows))


def pages(t, cap, spans):
    files = base.corpus(t['repo'])
    rows = [(p, n, files[p][n - 1]) for p, start, end in spans for n in range(start, end + 1)]
    assert all(n > 0 for _, n, _ in rows)
    if Path('budget/raw').is_dir():
        assert rows == list(base.source('paired', t, cap))
    original = context.render(rows)
    syntax, flow = annotations(rows, t['question'])
    room = cap - len(context.tokens(original))
    assert room >= 0
    # Spend a quarter of spare tokens on binding links. Keep AST tags identical.
    ast = annotate(syntax, room * 3 // 4)
    linked = annotate(flow, room // 4, ast)
    variants = dict(plain=original, ast=render(rows, ast), flow=render(rows, linked))
    assert all(len(context.tokens(v)) <= cap for v in variants.values())
    return variants, len(ast), sum(v != ast.get(i) for i, v in linked.items())


def jobs():
    manifests = [json.loads(line) for line in (HERE / 'runs.jsonl').read_text().splitlines()]
    spans = {(r['key'], r['cap']): r['spans'] for r in manifests}
    for t in base.panel():
        for cap in (4096, 8192):
            variants, syntax, flow = pages(t, cap, spans.pop((t['key'], cap)))
            for arm, text in variants.items():
                name = f"{t['key']}-{cap}-{arm}"
                yield name, base.prompt(t, 'plain', text), len(context.tokens(text)), syntax, flow
    assert not spans


def records(batch, saved=None):
    for name, prompt, tokens, syntax, flow in batch:
        d = saved.pop(name) if saved is not None else json.loads((ROOT / (name + '.json')).read_text())
        key, cap, arm = name.split('-')
        assert d['digest'] == sha256((base.VERSION + base.SYSTEM + prompt).encode()).hexdigest()
        yield dict(key=key, cap=int(cap), arm=arm, tokens=tokens, digest=d['digest'],
                   ast_lines=syntax if arm != 'plain' else 0,
                   linked_lines=flow if arm == 'flow' else 0, answer=d['answer'])


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--verify', action='store_true', help='rebuild prompts without an Agent')
    args = parser.parse_args()
    batch = list(jobs())
    if args.verify:
        rows = [json.loads(line) for line in RESULT.read_text().splitlines()]
        saved = {f"{r['key']}-{r['cap']}-{r['arm']}": r for r in rows}
        assert list(records(batch, saved)) == rows and not saved
        print(f'Checked {len(rows)} prompts')
        raise SystemExit
    base.agent.SYSTEM = base.SYSTEM
    ROOT.mkdir(parents=True, exist_ok=True)
    order = [(name, text) for name, text, *_ in batch]
    random.Random(158).shuffle(order)
    with ThreadPoolExecutor(9) as pool:
        list(pool.map(partial(base.run, root=ROOT), order))
    missing = [name for name, _ in order if not (ROOT / (name + '.json')).exists()]
    if missing:
        raise SystemExit(f'Missing {len(missing)} jobs')
    RESULT.write_text(''.join(json.dumps(r, ensure_ascii=False) + '\n' for r in records(batch)))
