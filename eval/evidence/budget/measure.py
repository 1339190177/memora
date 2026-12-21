"""Read private captures, emit metrics and answers without source snippets."""
import json
import sys
from functools import cache
from capture import HERE, DATA, CAPS, tasks, dest
from qa import PANEL, context
from score import native, norm, write


@cache
def source(repo, path):
    return (DATA.parent/'sources'/repo/path).read_text().splitlines()


def hits(t, rows):
    seen = {(p,n,line.strip()) for p,n,line in rows}
    bits = ''
    for loc in t['refs'].split():
        p, n = loc.rsplit(':',1)
        actual = source(t['repo'],p)[int(n)-1].strip()
        bits += str(int((p,int(n),actual) in seen))
    return bits or '-'


def compact(text, cap):
    prefix = context.ENC.decode(context.tokens(text)[:cap], errors='ignore')
    offset = 0
    for entry in json.loads(text)['entries']:
        for r in entry['ranges']:
            marker = '"text":'+json.dumps(r['text'],ensure_ascii=False)
            start = text.index(marker,offset)+len('"text":"')
            offset = start+len(marker)-len('"text":"')
            for n,line in enumerate(r['text'].split('\n'),r['start']):
                start += len(json.dumps(line,ensure_ascii=False))-2
                if start>len(prefix):
                    return
                yield entry['path'], n, line
                start += 2
            assert n == r['end']


def retrieval(variants=None):
    for t in tasks():
        engines = ['main','v2','wide','auggie','p0','p1','tuned','p0clip','p1clip','tunedclip']
        if variants:
            engines = variants
        elif t['group']=='blind':
            engines.extend(['width','graph','pairs','mmr','granularity'])
        for engine in engines:
            name = engine.removesuffix('clip')
            ranged = name not in ('main','v2','wide','auggie')
            prev = set()
            for cap in CAPS:
                call = (8192 if engine.endswith('clip') else cap) if ranged else 0
                record = json.loads(dest(name,t,call).read_text())
                text = record['text']
                total = len(context.tokens(text))
                if ranged and call == cap:
                    assert total<=cap, (t['key'],name,cap,total)
                rows = list(compact(text,cap) if ranged else native(name,text,cap))
                coords = {(p,n) for p,n,_ in rows}
                if ranged:
                    assert len(coords)==len(rows)
                yield dict(key=t['key'],group=t['group'],kind=t['kind'],engine=engine,cap=cap,
                           hits=hits(t,rows),tokens=min(total,cap),ms=record['ms'],lines=len(rows),
                           unique=len(coords),lost=len(prev-coords))
                prev=coords


def agents(variants=None):
    for t in tasks():
        if t['group']!='rust' or int(t['id']) not in PANEL:
            continue
        for engine in variants or ['base','main','v2','auggie','p0','p1','tuned']:
            for cap in CAPS[1:]:
                for mode in ['full','half']:
                    path = DATA/'runs'/f"{engine}-{t['key']}-{cap}-{mode}.json"
                    r = json.loads(path.read_text())
                    visible = [line for b in r['blocks'] for line in context.lines(b)]
                    assert sum(len(context.tokens(b)) for b in r['blocks']) == r['used'] <= cap
                    a = r['answer'] if isinstance(r['answer'],dict) else {}
                    values, refs = a.get('answers') or [], a.get('refs') or []
                    correct = list(map(norm,values)) == list(map(norm,t['values'].split()))
                    bits = hits(t,visible)
                    cited = bits!='-' and '0' not in bits and all(loc in refs for loc in t['refs'].split())
                    unknown = a.get('unknown') is True and not values
                    extra = {}
                    if variants:
                        coords = {f'{p}:{n}' for p,n,_ in visible}
                        extra['visible_refs'] = json.dumps([ref for ref in refs if ref in coords])
                    yield dict(**extra,key=t['key'],kind=t['kind'],engine=engine,cap=cap,mode=mode,
                               hits=bits,correct=int(correct and bits!='-'),cited=int(cited),unknown=int(unknown),
                               passed=int(unknown if bits=='-' else correct and cited),
                               calls=len(r['requests']),used=r['used'],ms=r['ms'],
                               answers=json.dumps(values,ensure_ascii=False),refs=json.dumps(refs,ensure_ascii=False),
                               actions=json.dumps(r['requests'],ensure_ascii=False))


if __name__=='__main__':
    if 'pairing' in sys.argv:
        write(HERE/'pairing/retrieval.tsv',retrieval(['baseline','paired']))
        write(HERE/'pairing/agents.tsv',agents(['baseline','baseline-guided','paired','paired-guided','baseline-bound','paired-bound']))
        sys.exit()
    if 'agents' not in sys.argv:
        write(HERE/'retrieval.tsv',retrieval())
    if 'retrieval' not in sys.argv:
        write(HERE/'agents.tsv',agents())
