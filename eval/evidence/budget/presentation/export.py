"""Export source coordinates and unmodified answers, without the private source blocks."""
from replay import (HERE, ROOT, SYSTEM, VERSION, context, json, panel, prepare,
                    prompt, sha256, source)


def ranges(rows):
    spans = []
    for p, n, _ in rows:
        if spans and spans[-1][0] == p and spans[-1][2]+1 == n:
            spans[-1][2] = n
        else:
            spans.append([p, n, n])
    return spans


def records():
    for t in panel():
        for cap in (4096,8192):
            rows, pages = prepare(t,cap)
            assert rows == list(source('paired', t, cap))
            arms = {}
            for arm, page in pages.items():
                path = ROOT/f"{t['key']}-{cap}-{arm}.json"
                data = json.loads(path.read_text())
                text = prompt(t, arm, page)
                assert data['digest']==sha256((VERSION+SYSTEM+text).encode()).hexdigest()
                arms[arm] = dict(tokens=len(context.tokens(page)), ms=data['ms'],
                                 answer=data['answer'])
            yield dict(key=t['key'], cap=cap, spans=ranges(rows), arms=arms)


if __name__=='__main__':
    payload = ''.join(json.dumps(row, ensure_ascii=False)+'\n' for row in records())
    (HERE/'runs.jsonl').write_text(payload)
