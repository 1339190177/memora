"""Run from a private directory with sources/, projects/, budget/ and auggie on PATH."""
import csv
import hashlib
import json
import os
from pathlib import Path
import subprocess as sp
import sys
from time import perf_counter

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path[:0] = [str(ROOT), str(ROOT.parent)]
import retrieve

TREE = 'a73e86cf81ef5eef16713ccacaf15c1fcb1ebb6a'
DATA = Path("budget")
CAPS = (2048, 4096, 8192)


def tasks():
    assert hashlib.sha256((HERE / 'cases.tsv').read_bytes().replace(b'\t""\t""\n',b'\t\t\n')).hexdigest() == 'ebbba0b2c47b578654a987d800e08f7cccb941a871f746de06f292999df3f7ee'
    for group, folder in [('rust', HERE), ('blind', ROOT/'optimized/round2/blind'),
                          ('fresh', ROOT/'optimized/fresh'), ('original', ROOT)]:
        with (folder/'cases.tsv').open() as f:
            for t in csv.DictReader(f, delimiter='\t'):
                if group != 'rust':
                    t.update(refs=' '.join(t[k] for k in ('a','b') if t[k] != '-'),
                             values=' '.join(t[k] for k in ('x','y')))
                else:
                    t['repo'] = 'ignore'
                for lang in ('en','zh'):
                    yield dict(t, group=group, key=group+t['id']+lang, lang=lang, question=t[lang])


def check(repo, path):
    if repo != 'ignore':
        return retrieve.check(repo, path)
    def git(*args):
        return sp.check_output(['git','-C',path,*args],text=True).strip()
    assert git('rev-parse','HEAD^{tree}') == TREE and not git('status','--porcelain','--ignored')


def dest(name, t, cap=0):
    return DATA/'raw'/f"{name}-{t['key']}-{cap}.json"


def capture(name, repo, batch):
    if name == 'auggie':
        import compare
        root = Path('projects', repo).resolve()
        check(repo, root)
        compare.CASES = [{'query': t['question']} for t in batch]

        def record(i, result, ms):
            body = '\n'.join(b['text'] for b in result['content'] if b['type']=='text')
            assert not result.get('isError') and 'Path: ' in body, body[:150]
            save(name, batch[i], 0, body, ms)
            yield None

        list(compare.augment(root, record, require_index=True))
        return
    root = Path('sources',repo).resolve()
    check(repo, root)
    native = name not in ('main','v2','wide')
    ver = 'main' if name == 'main' else 'v2'
    cmd = [os.environ['BIN'], '--project', root, '--db', DATA/(ver+repo+'.sqlite'),
           '--home', DATA/'home', 'mcp', '--code']
    with sp.Popen(cmd, stdin=sp.PIPE, stdout=sp.PIPE, text=True) as p:
        def rpc(i, method, params):
            msg = dict(jsonrpc='2.0', method=method, params=params)
            if i:
                msg['id'] = i
            print(json.dumps(msg), file=p.stdin, flush=True)
            if i:
                for line in p.stdout:
                    r = json.loads(line)
                    if r.get('id') == i:
                        return r['result']
                raise RuntimeError('closed')
        rpc(1,'initialize',dict(protocolVersion='2025-06-18',capabilities={},clientInfo=dict(name='eval',version='1')))
        rpc(None,'notifications/initialized',{})
        rpc(2,'tools/list',{})
        i = 2
        for t in ([dict(question='Describe source layout'), *batch] if native else batch):
            for cap in (CAPS if native else (0,)):
                if 'key' in t and dest(name,t,cap).exists():
                    continue
                args = dict(query=t['question'])
                if native:
                    args.update(budget_tokens=cap)
                elif name == 'wide':
                    args.update(limit=32)
                i += 1
                start = perf_counter()
                res = rpc(i,'tools/call',dict(name='code.context' if native else 'code.search', arguments=args))
                ms = (perf_counter()-start)*1000
                text = res['content'][0]['text']
                assert not res.get('isError'), text[:200]
                data = json.loads(text)
                assert data['semantic'] and not data.get('offline') and not data.get('stale')
                if 'key' in t:
                    save(name,t,cap,text,ms)
        p.stdin.close()


def save(name,t,cap,text,ms):
    with dest(name,t,cap).open('x') as f:
        json.dump(dict(text=text, ms=round(ms,2)),f)
    print(name,t['key'],cap,round(ms),flush=True)


if __name__ == '__main__':
    name = sys.argv[1]
    for repo in ['ignore',*retrieve.REPOS]:
        batch = [t for t in tasks() if t['repo']==repo and
                 (len(sys.argv)==2 or t['group'] in sys.argv[2:]) and
                 not dest(name,t,0 if name in ('main','v2','wide','auggie') else 8192).exists()]
        if name in ('main','v2','wide'):
            # code.search intentionally omits snippets repeated from a prior
            # response. Do not let one evaluation question affect another.
            for task in batch:
                capture(name,repo,[task])
        elif batch:
            capture(name,repo,batch)
