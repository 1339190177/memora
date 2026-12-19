#!/usr/bin/env python3
"""Evaluate small local models on closed-set Domain IR extraction.

The model only proposes candidates. This script scores parseability, closed-set
validity, evidence binding, and exact claim precision/recall against hand-written
facts. It never writes to the Memora database.
"""

import argparse
import json
import time
import urllib.request
from pathlib import Path


ROOT = Path(__file__).parent


def request_json(url, body, key):
    request = urllib.request.Request(
        url,
        data=json.dumps(body).encode(),
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {key}",
        },
    )
    with urllib.request.urlopen(request, timeout=180) as response:
        return json.load(response)


def catalog(port, key):
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/models",
        headers={"Authorization": f"Bearer {key}"},
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        body = json.load(response)
    return [item["id"] for item in body.get("data", []) if item.get("id")]


def strip_json_fence(text):
    text = text.strip()
    if text.startswith("```json"):
        text = text[len("```json") :]
    elif text.startswith("```JSON"):
        text = text[len("```JSON") :]
    if text.endswith("```"):
        text = text[:-3]
    return text.strip()


def prompt(case):
    allowed = "\n".join(f"- {value}" for value in case["allowed_ids"])
    evidence = "\n".join(f"- {value}" for value in case["evidence_ids"])
    facts = "\n".join(
        f'{index}. {fact["text"]} Evidence ID {fact["evidence"]}'
        for index, fact in enumerate(case["facts"], 1)
    )
    return f"""You are a closed-set classifier for software Domain IR.
For every fact, emit one claim object. Select IDs only from the lists below.
Never invent an ID, predicate, or evidence location.
Return a JSON array only. Do not use Markdown or explanation.

Allowed subject and object IDs
{allowed}

Allowed predicates
- realized_by
- enforced_by
- transitions_to
- calls
- verified_by
- uses
- constrains
- produces

Allowed evidence IDs
{evidence}

Output item schema
{{"accepted":true,"subject":"...","predicate":"...","object":"...","evidence":"..."}}

Facts
{facts}
"""


def expected(case):
    return {
        (
            fact["gold"]["subject"],
            fact["gold"]["predicate"],
            fact["gold"]["object"],
            fact["gold"]["evidence"],
        )
        for fact in case["facts"]
    }


def validate_items(case, items):
    allowed = set(case["allowed_ids"])
    predicates = {
        "realized_by",
        "enforced_by",
        "transitions_to",
        "calls",
        "verified_by",
        "uses",
        "constrains",
        "produces",
    }
    evidence = set(case["evidence_ids"])
    valid = []
    invalid = 0
    for item in items if isinstance(items, list) else []:
        if not isinstance(item, dict):
            invalid += 1
            continue
        key = (
            item.get("subject"),
            item.get("predicate"),
            item.get("object"),
            item.get("evidence"),
        )
        if (
            item.get("accepted") is not True
            or item.get("subject") not in allowed
            or item.get("object") not in allowed
            or item.get("predicate") not in predicates
            or item.get("evidence") not in evidence
        ):
            invalid += 1
            continue
        valid.append(key)
    return valid, invalid


def evaluate(model, case, port, key):
    body = {
        "model": model,
        "messages": [
            {
                "role": "system",
                "content": "Follow the closed-set JSON contract exactly. No Markdown.",
            },
            {"role": "user", "content": prompt(case)},
        ],
        "temperature": 0,
        "top_p": 1,
        "max_tokens": 600,
        "stream": False,
        "chat_template_kwargs": {"enable_thinking": False},
    }
    started = time.perf_counter()
    response = request_json(
        f"http://127.0.0.1:{port}/v1/chat/completions", body, key
    )
    elapsed_ms = (time.perf_counter() - started) * 1000
    content = response["choices"][0]["message"].get("content", "")
    parse_error = None
    items = None
    try:
        items = json.loads(strip_json_fence(content))
    except (json.JSONDecodeError, TypeError) as error:
        parse_error = str(error)

    valid, invalid = validate_items(case, items)
    predicted = set(valid)
    gold = expected(case)
    true_positive = len(predicted & gold)
    precision = true_positive / len(predicted) if predicted else 0
    recall = true_positive / len(gold) if gold else 1
    return {
        "model": model,
        "case": case["name"],
        "latency_ms": round(elapsed_ms, 1),
        "parse_valid": parse_error is None and isinstance(items, list),
        "candidate_count": len(items) if isinstance(items, list) else 0,
        "valid_count": len(valid),
        "invalid_count": invalid,
        "precision": round(precision, 3),
        "recall": round(recall, 3),
        "content": content,
        "parse_error": parse_error,
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=18460)
    parser.add_argument("--key", default="sk-omlx")
    parser.add_argument("--model", action="append", dest="models")
    parser.add_argument("--cases", type=Path, default=ROOT / "cases.json")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    models = args.models or ["Qwen3-0.6B-4bit", "Qwen3-1.7B-4bit"]
    available = catalog(args.port, args.key)
    missing = [model for model in models if model not in available]
    if missing:
        raise SystemExit(
            "requested model(s) are unavailable: "
            + ", ".join(missing)
            + "; served models: "
            + ", ".join(available)
        )
    cases = json.loads(args.cases.read_text())
    results = [
        evaluate(model, case, args.port, args.key)
        for model in models
        for case in cases
    ]
    payload = {"results": results}
    text = json.dumps(payload, ensure_ascii=False, indent=2)
    if args.output:
        args.output.write_text(text + "\n")
    print(text)


if __name__ == "__main__":
    main()
