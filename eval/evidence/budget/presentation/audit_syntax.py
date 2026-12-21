"""Offline comparison of new plain, AST and local binding answers."""
import csv
import json
from statistics import mean

import audit

HERE = audit.HERE
ARMS = ('plain', 'ast', 'flow')


def shared_items(t, coords, batch):
    """For each slot where all arms cite the visible gold line, compare values."""
    visible = set(coords)
    facts = [r['answer'].get('facts', []) if isinstance(r['answer'], dict) else []
             for r in batch]
    for i, (ref, value) in enumerate(zip(t['refs'].split(), t['values'].split(), strict=True)):
        if ref in visible and all(
            isinstance(f, list) and len(f) > i and isinstance(f[i], list)
            and len(f[i]) == 2 and f[i][0] == ref for f in facts
        ):
            yield [audit.norm(f[i][1]) == audit.norm(value) for f in facts]


def read():
    # audit.read checks the gold digest, panel membership, spans and hit maps.
    previous = {(r['key'], r['cap']): r for r in audit.read() if r['arm'] == 'plain'}
    with (HERE.parent / 'cases.tsv').open() as f:
        gold = {'rust' + t['id'] + lang: t for t in csv.DictReader(f, delimiter='\t')
                for lang in ('en', 'zh')}
    runs = [json.loads(line) for line in (HERE / 'syntax-runs.jsonl').read_text().splitlines()]
    index = {(r['key'], r['cap'], r['arm']): r for r in runs}
    assert len(index) == len(runs) == 384
    rows = []
    for line in (HERE / 'runs.jsonl').read_text().splitlines():
        manifest = json.loads(line)
        key, cap = manifest['key'], manifest['cap']
        old = previous.pop((key, cap))
        coords = [f'{p}:{n}' for p, start, end in manifest['spans']
                  for n in range(start, end + 1)]
        plain, ast, flow = batch = [index.pop((key, cap, arm)) for arm in ARMS]
        assert old['tokens'] == plain['tokens'] <= ast['tokens'] <= flow['tokens'] <= cap
        assert plain['ast_lines'] == plain['linked_lines'] == ast['linked_lines'] == 0
        assert 0 <= ast['ast_lines'] == flow['ast_lines'] <= len(coords)
        assert 0 <= flow['linked_lines'] <= len(coords)
        if not flow['linked_lines']:
            assert flow['tokens'] == ast['tokens']
        t = gold[key]
        shared = list(shared_items(t, coords, batch))
        for i, r in enumerate(batch):
            s = audit.score(t, coords, False, r['answer'])
            assert s['complete'] == old['complete']
            # In the two test panels the first slot is implementation and
            # the final one is always an assertion. The middle slot varies.
            roles = {}
            if t['kind'] == 'T':
                for role, slot in [('implementation', 0), ('assertion', -1)]:
                    ref = t['refs'].split()[slot]
                    roles[role + '_visible'] = ref in coords
                    roles[role] = audit.score(dict(refs=ref, values=''), coords, False, r['answer'])['cited']
            rows.append(dict(**r, **s, **roles, slots=len(shared), matched=sum(v[i] for v in shared),
                             kind=t['kind'], followup=old['followup']))
    assert not index and not previous
    return rows


def summarize(rows):
    for cap in (4096, 8192):
        print('cap arm complete correct cited strict ordered rejects exact/valid/total '
              'avg_tokens linked_pages strict_first/second strict_X/T shared_values T_impl/assert T_visible_impl/assert')
        passed = {}
        for arm in ARMS:
            page = [r for r in rows if r['cap'] == cap and r['arm'] == arm]
            pos = [r for r in page if r['kind'] != 'N']
            assert len(page) == 64 and len(pos) == 60
            passed[arm] = {r['key'] for r in pos if r['strict']}

            def total(k):
                return sum(r[k] for r in pos)

            print(cap, arm, *(total(k) for k in ('complete', 'correct', 'cited', 'strict', 'ordered')),
                  sum(r['unknown'] for r in page if r['kind'] == 'N'),
                  '/'.join(str(total(k)) for k in ('exact', 'valid', 'total')),
                  round(mean(r['tokens'] for r in page)),
                  sum(bool(r['linked_lines']) for r in page),
                  '/'.join(str(sum(r['strict'] for r in pos if r['followup'] == f))
                           for f in (False, True)),
                  '/'.join(str(sum(r['strict'] for r in pos if r['kind'] == k))
                           for k in ('X', 'T')),
                  f"{total('matched')}/{total('slots')}",
                  '/'.join(str(sum(r[k] for r in pos if r['kind'] == 'T'))
                           for k in ('implementation', 'assertion')),
                  '/'.join(str(sum(r[k] for r in pos if r['kind'] == 'T'))
                           for k in ('implementation_visible', 'assertion_visible')))
        for a, b in [('plain', 'ast'), ('ast', 'flow'), ('plain', 'flow')]:
            print(a, '->', b, 'gained', sorted(passed[b] - passed[a]),
                  'lost', sorted(passed[a] - passed[b]))


if __name__ == '__main__':
    summarize(read())
