"""Audit the same frozen questions and exact citation criteria as the parent study."""
import csv
import hashlib
import json
from math import ceil
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
CAPS = ('2048', '4096', '8192')


def read(name):
    with (HERE/name).open() as f:
        return list(csv.DictReader(f, delimiter='\t'))


def norm(v):
    return str(v).strip().strip("'\"`").removesuffix("()").casefold()


def check_retrieval(rows, gold):
    keys = {(r['engine'], r['key'], r['cap']) for r in rows}
    assert len(keys) == len(rows) == 1968
    for r in rows:
        assert int(r['tokens']) <= int(r['cap'])
        assert r['unique'] == r['lines']
        if r['group'] == 'rust':
            t = gold[r['key']]
            assert r['kind'] == t['kind'] and len(r['hits'].strip('-')) == len(t['refs'].split())
    for group, n in [('rust',150), ('original',100), ('fresh',24), ('blind',24)]:
        for engine in ('baseline','paired'):
            subset = [r for r in rows if r['group']==group and r['engine']==engine and r['kind']!='N']
            ms = sorted(float(r['ms']) for r in subset)
            print(group, engine, 'P50/P95', median(ms), ms[ceil(.95*len(ms))-1],
                  'lost', sum(int(r['lost']) for r in subset))
            for cap in CAPS:
                page = [r for r in subset if r['cap']==cap]
                assert len(page)==n
                full = [r for r in page if '0' not in r['hits']]
                print(cap,len(full),end=' ')
                if group=='rust':
                    tests = [r['hits'] for r in page if r['kind']=='T']
                    print('SXCTIH', [sum(r['kind']==k for r in full) for k in 'SXCTIH'],
                          'test positions', [sum(b[i]=='1' for b in tests) for i in range(3)],
                          'both test lines', sum(b[1:]=='11' for b in tests))
            print()


def check_agents(rows, gold):
    assert len({(r['engine'],r['key'],r['mode'],r['cap']) for r in rows})==len(rows)==768
    for r in rows:
        t = gold[r['key']]
        refs = json.loads(r['refs'])
        visible = json.loads(r['visible_refs'])
        assert set(visible) <= set(refs)
        assert r['kind']==t['kind'] and len(r['hits'].strip('-'))==len(t['refs'].split())
        assert len(json.loads(r['actions']))==int(r['calls']) and int(r['used'])<=int(r['cap'])
        correct = t['kind']!='N' and list(map(norm,json.loads(r['answers'])))==list(map(norm,t['values'].split()))
        cited = t['kind']!='N' and '0' not in r['hits'] and set(t['refs'].split())<=set(visible)
        assert correct==bool(int(r['correct'])) and cited==bool(int(r['cited']))
        assert (bool(int(r['unknown'])) if t['kind']=='N' else correct and cited)==bool(int(r['passed']))
        r['valid'] = len(set(visible) & set(t['refs'].split()))
        r['total'] = len(set(refs))
    print('engine cap mode correct cited strict rejected exact/total')
    for engine in sorted({r['engine'] for r in rows}):
        for cap in CAPS[1:]:
            for mode in ('full','half'):
                subset = [r for r in rows if r['engine']==engine and r['mode']==mode and r['cap']==cap]
                pos = [r for r in subset if r['kind']!='N']
                assert len(pos)==30 and len(subset)==32
                print(engine,cap,mode,*[sum(int(r[k]) for r in pos) for k in ['correct','cited','passed']],
                      sum(int(r['unknown']) for r in subset if r['kind']=='N'),
                      sum(r['valid'] for r in pos),sum(r['total'] for r in pos))


if __name__ == '__main__':
    raw = (HERE/'../cases.tsv').read_bytes().replace(b'\t""\t""\n',b'\t\t\n')
    assert hashlib.sha256(raw).hexdigest()=='ebbba0b2c47b578654a987d800e08f7cccb941a871f746de06f292999df3f7ee'
    gold = {'rust'+t['id']+lang:t for t in read('../cases.tsv') for lang in ['en','zh']}
    check_retrieval(read('retrieval.tsv'), gold)
    check_agents(read('agents.tsv'), gold)
