"""Conservative diagnostic for verbatim LongMemEval answer-bearing turns."""
import argparse
import json
import re
import statistics
from pathlib import Path
from qa import load_rows


def visible_turns(row, question):
    text = row['recall_text']
    markers = list(re.finditer(r'(?m)^\[#\d+\] ', text))
    assert len(markers) == len(row['recall'])
    records = {}
    for index, (marker, ids) in enumerate(zip(markers, row['recall'])):
        end = min(24000, markers[index+1].start() if index+1 < len(markers) else len(text))
        for source in ids:
            records[source] = text[marker.end():end]
    gold = set(question['answer_session_ids'])
    turns = [(sid, f"{turn['role']}: {turn['content']}")
             for sid, session in zip(question['haystack_session_ids'], question['haystack_sessions'])
             if sid in gold for turn in session if turn.get('has_answer')]
    return sum(turn in records.get(sid, '') for sid, turn in turns), len(turns)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--longmemeval', type=Path, required=True)
    parser.add_argument('--regression', type=Path, required=True)
    parser.add_argument('--blind', type=Path, required=True)
    parser.add_argument('--base', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    original = {q['question_id']:q for q in json.loads(args.longmemeval.read_bytes())}
    arms = {name:{r['id']:r for r in load_rows(getattr(args, name))} for name in ('base','candidate')}
    result = []
    for split in ('regression','blind'):
        ids = [q['id'] for g in load_rows(getattr(args,split)) if g['dataset']=='longmemeval-s' for q in g['questions']]
        for arm, rows in arms.items():
            counts = [visible_turns(rows[key], original[key]) for key in ids]
            counts = [(hits,total) for hits,total in counts if total]
            result.append({'split':split,'arm':arm,'questions':len(counts),
                           'macro_full_turn_recall':statistics.mean(h/t for h,t in counts),
                           'any_full_turn':sum(h>0 for h,t in counts),
                           'fully_visible_turns':sum(h for h,t in counts),'marked_turns':sum(t for h,t in counts)})
    args.output.write_text(json.dumps(result,indent=2)+'\n')
    print(json.dumps(result,indent=2))


if __name__ == '__main__':
    main()
