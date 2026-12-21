"""Pair the frozen questions, retrieval, answer and judge artifacts by question ID."""
import argparse
import collections
import csv
import json
import math
import re
import statistics
from pathlib import Path
from qa import load_rows, normalize


def recall(row, key, gold):
    returned = {source for group in row[key] for source in group}
    return len(gold & returned) / len(gold)


def reader_recall(row, gold):
    # Recall over parent markers actually present in the original reader's
    # 24,000-character input. This is not passage-level gold coverage.
    markers = list(re.finditer(r"(?m)^\[#\d+\] ", row['recall_text']))
    assert len(markers) == len(row['recall']), (row['id'], len(markers), row['returned'])
    returned = {source for marker, group in zip(markers, row['recall'])
                if marker.end() < 24000 for source in group}
    return len(gold & returned) / len(gold)


def f1(prediction, answer):
    a, b = normalize(prediction).split(), normalize(answer).split()
    common = sum((collections.Counter(a) & collections.Counter(b)).values())
    return 2*common/(len(a)+len(b)) if common else float(not a and not b)


def read_index(path):
    rows = load_rows(path)
    indexed = {row['id']:row for row in rows}
    assert len(indexed) == len(rows), f'duplicate case IDs: {path}'
    return indexed


def percentile95(values):
    return sorted(values)[math.ceil(len(values)*.95)-1]


def paired(old, new):
    return [sum(b>a for a,b in zip(old,new)), sum(b==a for a,b in zip(old,new)), sum(b<a for a,b in zip(old,new))]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--regression', type=Path, required=True)
    parser.add_argument('--blind', type=Path, required=True)
    for arm in ('base','candidate'):
        for name in ('retrieval','answers','judgments'):
            parser.add_argument(f'--{arm}-{name}', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    questions = {}
    for split in ('regression','blind'):
        for group in load_rows(getattr(args, split)):
            for q in group['questions']:
                questions[q['id']] = (split,group['dataset'],group['group'],q)
    arms = {arm:{name:read_index(getattr(args,f'{arm}_{name}')) for name in ('retrieval','answers','judgments')} for arm in ('base','candidate')}
    assert len(questions)==700
    for arm in arms.values():
        for index in arm.values():
            assert set(index)==set(questions), 'all questions must be scored'
    rows=[]
    for key,(split,dataset,group,q) in questions.items():
        row={'split':split,'dataset':dataset,'group':group,'id':key,'category':q['category'],'gold':' '.join(q['gold'])}
        for arm,sources in arms.items():
            retrieval,answer,judge=(sources[name][key] for name in ('retrieval','answers','judgments'))
            assert judge['grade'] in ('YES','NO')
            values = {'mode':retrieval['mode'],'candidate_recall10':recall(retrieval,'candidates10',set(q['gold'])),'final_recall':recall(retrieval,'recall',set(q['gold'])),'reader_parent_recall':reader_recall(retrieval,set(q['gold'])),
                      'returned':retrieval['returned'],'retrieval_ms':retrieval['recall_ms'],'context_bytes':len(retrieval['recall_text'].encode()),
                      'judge_pass':int(judge['grade']=='YES'),'em':int(normalize(answer['answer'])==normalize(q['answer'])),
                      'f1':f1(answer['answer'],q['answer']),'qa_prompt_tokens':(answer.get('usage') or {}).get('prompt_tokens',0),
                      'qa_seconds':answer.get('seconds',0)}
            row.update({f'{arm}_{name}':value for name,value in values.items()})
        rows.append(row)
    args.output.mkdir(parents=True,exist_ok=True)
    with (args.output/'scores.tsv').open('w') as out:
        writer=csv.DictWriter(out, fieldnames=list(rows[0]), delimiter='\t')
        writer.writeheader();writer.writerows(rows)
    report=[]
    for split in ('regression','blind'):
        for dataset in ('locomo','longmemeval-s'):
            group=[r for r in rows if r['split']==split and r['dataset']==dataset]
            summary={'split':split,'dataset':dataset,'n':len(group)}
            for arm in ('base','candidate'):
                get=lambda key:[r[f'{arm}_{key}'] for r in group]
                summary[arm]={key:statistics.mean(get(key)) for key in ('candidate_recall10','final_recall','reader_parent_recall','returned','context_bytes','judge_pass','em','f1','qa_prompt_tokens')}
                summary[arm].update(retrieval_p50=statistics.median(get('retrieval_ms')),retrieval_p95=percentile95(get('retrieval_ms')),
                                    empty=sum(x==0 for x in get('returned')),qa_p50=statistics.median(get('qa_seconds')),modes=dict(collections.Counter(get('mode'))))
            for key in ('final_recall','judge_pass'):
                summary[f'paired_{key}']=paired([r[f'base_{key}'] for r in group],[r[f'candidate_{key}'] for r in group])
            report.append(summary)
    (args.output/'summary.json').write_text(json.dumps(report,indent=2)+'\n')
    for row in report:
        print(row['split'],row['dataset'],row['n'], 'R',round(row['base']['final_recall'],4),'->',round(row['candidate']['final_recall'],4),
              'QA',round(row['base']['judge_pass'],4),'->',round(row['candidate']['judge_pass'],4),
              'ms P50/P95',round(row['base']['retrieval_p50'],1),round(row['base']['retrieval_p95'],1),'->',round(row['candidate']['retrieval_p50'],1),round(row['candidate']['retrieval_p95'],1))


if __name__ == '__main__':
    main()
