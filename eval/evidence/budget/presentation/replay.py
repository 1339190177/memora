"""Compare line presentation over #158 captures. Run from the private capture root."""
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from pathlib import Path
import random
import re
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from qa import BOUND, PANEL, agent, context, source, tasks, corpus

ARMS = ('plain', 'role', 'id', 'both', 'group')
ROOT = Path('budget/presentation')
LEGEND = 'Line hints (heuristic): D declaration, W write, R read, C call, B branch, A assertion.'
SYSTEM = BOUND.replace('relative/path:line', 'citation')
VERSION = 'paired-3970c03'


def role(line):
    s = line.strip()
    if s.startswith(('//', '#')) or not s:
        return ''
    if re.match(r'(?:debug_)?assert\w*!', s):
        return 'A'
    if re.search(r'\b(fn|struct|enum|trait|impl|type|const)\s+', s):
        return 'D'
    if '=>' in s or re.search(r'\b(if|match|while)\b', s):
        return 'B'
    if re.search(r'(?<![!<>=])=(?!=|>)', s) or re.match(r'\w+: (true|false)\b', s):
        return 'W'
    if re.search(r'\w+\s*\(', s):
        return 'C'
    return 'R' if re.search(r'\.\w+', s) else ''


def groups(rows):
    """Index visible lines by shared names. Never claim a resolved graph edge."""
    index = defaultdict(list)
    for i, (path, _, line) in enumerate(rows, 1):
        tag = role(line)
        if not tag:
            continue
        for word in sorted(set(re.findall(r'(?:\.|::|\bfn\s+)([A-Za-z_]\w{3,})\b', line))):
            if word not in ('clone','unwrap','into','from','default','expect','as_ref'):
                index[word].append((tag, path, i))
    candidates = []
    for word, uses in index.items():
        tags = {tag for tag, _, _ in uses}
        files = {path for _, path, _ in uses}
        if len(tags) < 2 or len(uses) > 12:
            continue
        priority = (len(files)>1, 'A' in tags or 'W' in tags, len(tags), -uses[0][2])
        ids = ' '.join(f'E{i}' for _, _, i in uses[:6])
        candidates.append((priority, word+' '+ids))
    return [s for _, s in sorted(candidates, reverse=True)[:6]]


def render(rows, arm):
    use_ids = arm in ('id', 'both', 'group')
    hints = arm in ('role', 'both', 'group')
    out = [LEGEND] if hints else []
    prev = None
    for i, (path, n, line) in enumerate(rows, 1):
        if prev != (path, n-1):
            out.append('Path: '+path)
        prev = (path, n)
        label = f'E{i}' if use_ids else str(n)
        tag = role(line) if hints else ''
        out.append(f'{label}{tag}\t{line}')
    if arm=='group' and (links := groups(rows)):
        out.extend(['Shared names (unverified)', *links])
    return '\n'.join(out)


def prepare(t, cap):
    rows = list(source('paired', t, cap))
    assert len({(p,n) for p,n,_ in rows}) == len(rows)
    files = corpus(t['repo'])
    assert all(n>0 and files[p][n-1]==s for p,n,s in rows)
    # Enforce identical visible source even if the longest rendering overflows.
    while rows:
        pages = {arm: render(rows, arm) for arm in variants(t)}
        size = max(len(context.tokens(page)) for page in pages.values())
        if size <= cap:
            return rows, pages
        rows = rows[:-max(1, (size-cap)//12)]
    raise ValueError('no code fits')


def prompt(t, arm, page):
    ref = ('Use the displayed E number alone as citation, e.g. E12.'
           if arm in ('id','both','group') else
           'Use the displayed relative path and line as citation, e.g. src/lib.rs:12.')
    return (f"Project: {t['repo']}\nQuestion: {t['question']}\n{ref} "
            "Exclude any role suffix.\n"+page+"\nAnswer now. No more tools.")


def run(job, root=ROOT):
    name, text = job
    target = root/(name+'.json')
    digest = sha256((VERSION+SYSTEM+text).encode()).hexdigest()
    if target.exists():
        assert json.loads(target.read_text())['digest']==digest
        return
    start = time.monotonic()
    try:
        answer, credits = agent.ask(text, False)
        record = dict(answer=answer, credits=credits, digest=digest,
                      ms=round((time.monotonic()-start)*1000))
        with target.open('x') as f:
            json.dump(record, f)
        print(name, 'ok', flush=True)
    except Exception as e:
        print(name, 'ERROR', str(e)[:120], flush=True)


# Stratified by kind, sampled without replacement from the rest of cases.tsv
# with random.Random(158), sorted kind order, same counts as PANEL.
EXTRA = [8, 10, 13, 20, 21, 26, 30, 39, 46, 48, 52, 53, 64, 67, 68, 79]


def panel():
    return [t for t in tasks() if t['group']=='rust' and int(t['id']) in PANEL+EXTRA]


def variants(t):
    return ARMS if int(t['id']) in PANEL else ('plain', 'both')


if __name__=='__main__':
    agent.SYSTEM = SYSTEM
    ROOT.mkdir(exist_ok=True)
    jobs = []
    for t in panel():
        for cap in (4096,8192):
            rows, pages = prepare(t, cap)
            for arm, page in pages.items():
                jobs.append((f"{t['key']}-{cap}-{arm}", prompt(t,arm,page)))
    random.Random(158).shuffle(jobs)
    with ThreadPoolExecutor(9) as pool:
        list(pool.map(run, jobs))
    missing = [name for name,_ in jobs if not (ROOT/(name+'.json')).exists()]
    if missing:
        raise SystemExit(f'Missing {len(missing)} jobs')
