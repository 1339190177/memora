"""Use frozen inputs and one local model configuration for answer and judgment."""
import argparse
import concurrent.futures
import json
import re
import string
import time
import urllib.request
from pathlib import Path


def load_rows(path):
    with path.open(encoding='utf-8') as stream:
        return [json.loads(line) for line in stream]


def normalize(text):
    text = ''.join(ch for ch in text.lower() if ch not in string.punctuation)
    return ' '.join(re.sub(r'\b(a|an|the)\b', ' ', text).split())


def post(url, payload):
    request = urllib.request.Request(url.rstrip('/') + '/v1/chat/completions', json.dumps(payload).encode(), {'Content-Type': 'application/json'})
    with urllib.request.urlopen(request, timeout=180) as response:
        return json.load(response)


def answer(row, question, date, url, model):
    # Same reader budget and prompt as the original evaluation.
    context = row['recall_text'][:24000]
    prompt = f"Question: {question['question']}\n" + (f"Question date: {date}\n" if date else '') + f"Conversation evidence:\n{context}"
    payload = {'model': model, 'temperature': 0, 'seed': 42, 'max_tokens': 64, 'messages': [
        {'role': 'system', 'content': 'Answer the question using the provided conversation evidence. Give only a concise direct answer. If the evidence is insufficient, answer Unknown.'},
        {'role': 'user', 'content': prompt}]}
    start = time.monotonic()
    response = post(url, payload)
    return {'dataset': row['dataset'], 'id': row['id'], 'answer': response['choices'][0]['message']['content'],
            'usage': response.get('usage'), 'seconds': time.monotonic()-start, 'context_chars': len(context)}


def judge(row, question, url, model):
    result = {'dataset': row['dataset'], 'id': row['id']}
    prediction = row['answer']
    if normalize(prediction) == normalize(question['answer']):
        return {**result, 'grade': 'YES', 'reason': 'normalized exact match'}
    if normalize(prediction) == 'unknown':
        return {**result, 'grade': 'NO', 'reason': 'unknown'}
    payload = {'model': model, 'temperature': 0, 'seed': 42, 'max_tokens': 8, 'grammar': 'root ::= "YES" | "NO"',
               'messages': [{'role': 'system', 'content': 'Grade the candidate answer to the question against the reference answer. Return exactly YES if the candidate conveys all material facts in the reference with no contradiction; otherwise return NO. Equivalent names, date formats, numerical forms and wording are allowed. Unknown, missing, or materially incomplete answers are NO.'},
                            {'role': 'user', 'content': json.dumps({'question': question['question'], 'reference': question['answer'], 'candidate': prediction})}]}
    raw = post(url, payload)['choices'][0]['message']['content'].strip()
    match = re.fullmatch(r'(YES|NO)[.!]?', raw, re.I)
    if not match:
        raise ValueError(f'Invalid judge response for {row["id"]}: {raw!r}')
    return {**result, 'grade': match.group(1).upper(), 'raw': raw}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['answer', 'judge'])
    parser.add_argument('--cases', nargs='+', required=True, type=Path)
    parser.add_argument('--input', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--longmemeval', type=Path, required=True)
    parser.add_argument('--url', default='http://127.0.0.1:19384')
    parser.add_argument('--model', default='llama3.1-8b')
    parser.add_argument('--workers', type=int, default=4)
    args = parser.parse_args()
    questions = {q['id']: q for path in args.cases for g in load_rows(path) for q in g['questions']}
    dates = {q['question_id']: q.get('question_date', '') for q in json.loads(args.longmemeval.read_bytes())}
    rows = load_rows(args.input)
    # Resumable, keyed by question ID. Failed calls remain visibly unscored.
    previous = {row['id'] for row in load_rows(args.output)} if args.output.exists() else set()
    rows = [row for row in rows if row['id'] not in previous]
    def run(row):
        if args.mode == 'answer':
            return answer(row, questions[row['id']], dates.get(row['id'], ''), args.url, args.model)
        return judge(row, questions[row['id']], args.url, args.model)
    with args.output.open('a', encoding='utf-8') as out, concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as executor:
        futures = {executor.submit(run, row): row for row in rows}
        for future in concurrent.futures.as_completed(futures):
            row = futures[future]
            try:
                result = future.result()
                out.write(json.dumps(result) + '\n')
                out.flush()
            except Exception as error:
                print(row['id'], repr(error), flush=True)


if __name__ == '__main__':
    main()
