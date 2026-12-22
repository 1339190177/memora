"""Freeze the original and disjoint question samples from the two public datasets."""
import argparse
import hashlib
import json
import random
from pathlib import Path


def locomo_groups(data, seed, excluded):
    rng = random.Random(seed)
    for conversation in data:
        documents = []
        for key, turns in conversation['conversation'].items():
            if key.startswith('session_') and isinstance(turns, list):
                date = conversation['conversation'][key + '_date_time']
                documents.extend({'id': turn['dia_id'], 'text': f"{date} | {turn['speaker']}: {turn['text']}"} for turn in turns)
        ids = {document['id'] for document in documents}
        group = conversation['sample_id']
        eligible = [(i, question) for i, question in enumerate(conversation['qa'])
                    if f'{group}:{i}' not in excluded and question['category'] != 5
                    and question.get('evidence') and set(question['evidence']) <= ids]
        questions = []
        for i, question in sorted(rng.sample(eligible, 30)):
            questions.append({'id': f'{group}:{i}', 'question': question['question'], 'gold': question['evidence'],
                              'answer': str(question['answer']), 'category': str(question['category'])})
        yield {'dataset': 'locomo', 'group': group, 'documents': documents, 'questions': questions}


def longmemeval_groups(data, seed, excluded):
    eligible = [q for q in data if q['question_id'] not in excluded and q['answer_session_ids']
                and set(q['answer_session_ids']) <= set(q['haystack_session_ids']) and '_abs' not in q['question_id']]
    for q in sorted(random.Random(seed).sample(eligible, 50), key=lambda q: q['question_id']):
        documents = []
        for sid, date, turns in zip(q['haystack_session_ids'], q['haystack_dates'], q['haystack_sessions']):
            text = date + '\n' + '\n'.join(f"{t['role']}: {t['content']}" for t in turns)
            documents.append({'id': sid, 'text': text})
        question = {'id': q['question_id'], 'question': q['question'], 'gold': q['answer_session_ids'],
                    'answer': str(q['answer']), 'category': q['question_type']}
        yield {'dataset': 'longmemeval-s', 'group': q['question_id'], 'documents': documents, 'questions': [question]}


def write(path, groups):
    with path.open('w', encoding='utf-8') as stream:
        for group in groups:
            stream.write(json.dumps(group) + '\n')
    print(path.name, hashlib.sha256(path.read_bytes()).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--locomo', type=Path, required=True)
    parser.add_argument('--longmemeval', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    locomo = json.loads(args.locomo.read_bytes())
    longmemeval = json.loads(args.longmemeval.read_bytes())
    args.output.mkdir(parents=True, exist_ok=True)
    regression = list(locomo_groups(locomo, 42, set())) + list(longmemeval_groups(longmemeval, 42, set()))
    used = {q['id'] for group in regression for q in group['questions']}
    blind = list(locomo_groups(locomo, 20261221, used)) + list(longmemeval_groups(longmemeval, 20261221, used))
    assert len(used) == 350 and len({q['id'] for g in blind for q in g['questions']}) == 350
    assert not used.intersection(q['id'] for group in blind for q in group['questions'])
    write(args.output/'regression.jsonl', regression)
    write(args.output/'blind.jsonl', blind)
    combined = {group['group']: group for group in regression}
    for group in blind:
        if group['group'] in combined:
            same = combined[group['group']]
            assert same['documents'] == group['documents']
            same['questions'].extend(group['questions'])
        else:
            combined[group['group']] = group
    write(args.output/'candidate-all.jsonl', combined.values())


if __name__ == '__main__':
    main()
