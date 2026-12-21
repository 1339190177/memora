"""Re-score the five arms from the shared coordinate manifests using stdlib alone."""
import csv
import hashlib
import json
from pathlib import Path
from statistics import mean

HERE = Path(__file__).resolve().parent
ARMS = ('plain', 'role', 'id', 'both', 'group')


def norm(v):
    return str(v).strip().strip("'\"`").removesuffix("()").casefold()


def score(t, coords, ids, answer):
    gold = t['refs'].split()
    values = t['values'].split()
    visible = set(coords)
    complete = bool(gold) and set(gold) <= visible
    lookup = {f'E{i}': loc for i,loc in enumerate(coords,1)} if ids else {c:c for c in coords}
    facts = answer.get('facts', []) if isinstance(answer,dict) else []
    if not isinstance(facts,list) or not all(
        isinstance(f,list) and len(f)==2 and isinstance(f[0],str) for f in facts
    ):
        facts = []
    unknown = isinstance(answer,dict) and answer.get('unknown') is True and not facts
    # A suffix, an out-of-range ID or an unseen coordinate remains a miss.
    refs = {ref for ref,_ in facts}
    resolved = {lookup[r] for r in refs if r in lookup}
    correct = bool(values) and list(map(norm,values))==[norm(v) for _,v in facts]
    cited = bool(gold) and set(gold)<=resolved
    strict = correct and cited
    ordered = strict and [lookup.get(r) for r,_ in facts]==gold
    return dict(complete=complete,correct=correct,cited=cited,strict=strict,
                ordered=ordered,unknown=unknown,valid=len(resolved),total=len(refs),
                exact=len(resolved & set(gold)))


def read():
    cases = HERE.parent/'cases.tsv'
    raw = cases.read_bytes().replace(b'\t""\t""\n',b'\t\t\n')
    assert hashlib.sha256(raw).hexdigest()=='ebbba0b2c47b578654a987d800e08f7cccb941a871f746de06f292999df3f7ee'
    with cases.open() as f:
        gold = {'rust'+t['id']+lang:t for t in csv.DictReader(f,delimiter='\t')
                for lang in ('en','zh')}
    with (HERE.parent/'pairing/agents.tsv').open() as f:
        expected = {(r['key'],int(r['cap'])):r for r in csv.DictReader(f,delimiter='\t')
                    if r['engine']=='paired' and r['mode']=='full'}
    assert len(expected)==64
    extra = {('rust'+str(i)+lang,cap) for i in (8,10,13,20,21,26,30,39,46,48,52,53,64,67,68,79)
             for lang in ('en','zh') for cap in (4096,8192)}
    with (HERE.parent/'pairing/retrieval.tsv').open() as f:
        extra_rows = {(r['key'],int(r['cap'])):r for r in csv.DictReader(f,delimiter='\t')
                      if r['engine']=='paired' and (r['key'],int(r['cap'])) in extra}
    assert set(extra_rows)==extra and not extra.intersection(expected)
    rows = []
    for line in (HERE/'runs.jsonl').read_text().splitlines():
        data = json.loads(line)
        key, cap = data['key'], data['cap']
        followup = (key,cap) in extra
        previous = (extra_rows if followup else expected).pop((key,cap))
        t = gold[key]
        coords = [f'{p}:{n}' for p,start,end in data['spans'] for n in range(start,end+1)]
        assert len(set(coords))==len(coords)
        hits = ''.join(str(int(loc in coords)) for loc in t['refs'].split()) or '-'
        assert hits==previous['hits']
        assert set(data['arms'])==({'plain','both'} if followup else set(ARMS))
        for arm,d in data['arms'].items():
            assert 0<d['tokens']<=cap
            if arm=='plain' and not followup:
                assert d['tokens']==int(previous['used'])
            s = score(t,coords,arm in ('id','both','group'),d['answer'])
            rows.append(dict(key=key,arm=arm,followup=followup,cap=cap,kind=t['kind'],tokens=d['tokens'],**s))
    assert not expected and not extra_rows and len(rows)==448
    return rows


def summarize(rows, arms):
    for cap in (4096,8192):
        print('cap arm complete correct cited strict ordered rejects exact/valid/total avg_tokens wins losses')
        for arm in arms:
            page = [r for r in rows if r['cap']==cap and r['arm']==arm]
            pos = [r for r in page if r['kind']!='N']
            assert len(pos)==30 and len(page)==32
            def total(k):
                return sum(r[k] for r in pos)
            passed = {r['key'] for r in pos if r['strict']}
            if arm=='plain':
                baseline = passed
            print(cap,arm,*(total(k) for k in ['complete','correct','cited','strict','ordered']),
                  sum(r['unknown'] for r in page if r['kind']=='N'),
                  '/'.join(str(total(k)) for k in ['exact','valid','total']),
                  round(mean(r['tokens'] for r in page)),len(passed-baseline),len(baseline-passed))


if __name__=='__main__':
    results = read()
    print('Original panel')
    summarize([r for r in results if not r['followup']], ARMS)
    print('Follow-up')
    summarize([r for r in results if r['followup']], ('plain','both'))
