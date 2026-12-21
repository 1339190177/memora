"""Standard-library audit. Prints results by suite, ablation and replay policy."""
import csv
import hashlib
import json
import math
from pathlib import Path
from statistics import mean, median

ROOT = Path(__file__).resolve().parent
CAPS = ['2048','4096','8192']


def read(file):
    with (ROOT/file).open() as f:
        return list(csv.DictReader(f,delimiter='\t'))


def select(rows, **filters):
    return [r for r in rows if all(r[k]==v for k,v in filters.items())]


def latency(rows):
    ms = sorted(float(r['ms']) for r in rows)
    return f"{median(ms):.0f}/{ms[math.ceil(len(ms)*.95)-1]:.0f}"


def norm(v):
    return str(v).strip().strip("'\"`").removesuffix("()").casefold()


def check():
    assert hashlib.sha256((ROOT/'cases.tsv').read_bytes().replace(b'\t""\t""\n',b'\t\t\n')).hexdigest() == 'ebbba0b2c47b578654a987d800e08f7cccb941a871f746de06f292999df3f7ee'
    gold = {'rust'+t['id']+lang:t for t in read('cases.tsv') for lang in ['en','zh']}
    rows = read('retrieval.tsv')
    keys = {(r['key'],r['engine'],r['cap']) for r in rows}
    assert len(keys)==len(rows)==10200
    for r in rows:
        assert 0<=int(r['tokens'])<=int(r['cap'])
        if r['group']=='rust':
            assert len(gold[r['key']]['refs'].split())==len(r['hits'].strip('-'))
    for group, count in [('rust',150),('original',100),('fresh',24),('blind',24)]:
        print(group,count,'full @2/4/8, latency ms, lost lines, duplicate %, anchors/kToken @4/8')
        subset = [r for r in rows if r['group']==group and r['kind']!='N']
        for name in sorted({r['engine'] for r in subset}):
            runs = select(subset,engine=name)
            pages = [select(runs,cap=c) for c in CAPS]
            assert all(len(page)==count for page in pages)
            assert all({r['key'] for r in page}=={r['key'] for r in pages[0]} for page in pages)
            full = [sum('0' not in r['hits'] for r in page) for page in pages]
            density = [round(sum(r['hits'].count('1') for r in page)*1000/sum(int(r['tokens']) for r in page),3) for page in pages[1:]]
            duplicates = 1-sum(int(r['unique']) for r in runs)/sum(int(r['lines']) for r in runs)
            print(name,full,latency(runs),sum(int(r['lost']) for r in runs),round(100*duplicates,2),density)
            if group=='rust' and name in ['auggie','p1','tuned']:
                print('  SXCTIH',[[sum('0' not in r['hits'] for r in page if r['kind']==kind) for kind in 'SXCTIH'] for page in pages[1:]])
    answers=read('agents.tsv')
    assert len({(r['key'],r['engine'],r['mode'],r['cap']) for r in answers})==len(answers)==896
    for r in answers:
        t=gold[r['key']]
        positive=t['kind']!='N'
        ok=list(map(norm,json.loads(r['answers'])))==list(map(norm,t['values'].split()))
        cited=positive and '0' not in r['hits'] and all(ref in json.loads(r['refs']) for ref in t['refs'].split())
        assert (ok and positive)==bool(int(r['correct'])) and cited==bool(int(r['cited']))
        assert (ok and cited if positive else bool(int(r['unknown'])))==bool(int(r['passed']))
        assert len(json.loads(r['actions']))==int(r['calls']) and int(r['used'])<=int(r['cap'])
    print('engine budget mode correct cited strict /30, rejection /2, calls, ms')
    for name in ['base','main','v2','auggie','p0','p1','tuned']:
        for cap in CAPS[1:]:
            for mode in ['full','half']:
                group=select(answers,engine=name,mode=mode,cap=cap)
                pos=[r for r in group if r['kind']!='N']
                assert len(group)==32 and len(pos)==30
                print(name,cap,mode,*[sum(int(r[k]) for r in pos) for k in ['correct','cited','passed']],
                      sum(int(r['unknown']) for r in group if r['kind']=='N'),
                      round(mean(int(r['calls']) for r in group),2),latency(group))


if __name__=='__main__':
    check()
