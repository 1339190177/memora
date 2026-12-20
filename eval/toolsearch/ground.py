"""Turn-local candidate selection for the optional retrieval probe."""
import json
import re


def query(task):
    # Prefer qualified member names, then a file stem or explicit identifier.
    member = re.search(r"\b([A-Z]\w*)(?:::|\.)([a-z_]\w*)\b", task)
    if member:
        return f"{member[1]}::{member[2]}"
    path = re.search(r"(?:[\w.-]+/)+([\w-]+)\.\w+", task)
    if path:
        return path[1]
    ident = re.search(r"\b[a-z]\w*(?:[A-Z]|_)\w+\b", task)
    if ident:
        return ident[0]
    terms = re.search(r"\b(\w+) (?:methods|functions)\b", task)
    if terms:
        return terms[1]
    return re.split(r"[.?!](?:\s|$)", task, maxsplit=1)[0]


def candidates(hits, key, render=None):
    """Bound source evidence and favor exact names in the top matching file."""
    def exact(hit):
        return hit["name"].rsplit("::", 1)[-1] == key.rsplit("::", 1)[-1]

    matches = [hit for hit in hits if exact(hit)]
    if "::" in key:
        # Anchor overload selection on the owner before considering siblings.
        matches.sort(key=lambda hit: hit["name"] != key)
    if matches:
        hits = [h for h in matches if h["path"] == matches[0]["path"]]
    else:
        # Prefer names with matching words over a class whose name is in the task.
        words = set(re.findall(r"[a-z]+", key.lower()))

        def score(hit):
            name = hit["name"].rsplit("::", 1)[-1]
            parts = re.sub(r"([a-z])([A-Z])", r"\1 \2", name).lower().split()
            return len({part for part in parts if len(part) > 2 and part in words})

        hits = sorted(hits, key=score, reverse=True)
    if render:
        return [render(hit) for hit in hits[:3]]
    result = []
    for hit in hits[:3]:
        lines = hit.get("snippet", "").splitlines()[:14]
        start = hit["snippet_start"]
        result.append(dict(symbol=hit["name"], file=hit["path"], line=hit["start"],
                           source=[f"{start+i} {line[:200]}" for i, line in enumerate(lines)]))
    return result


class Turn:
    """One host search at most. Never infer or dispatch a delegated operation."""

    def __init__(self, task, render=None):
        self.render = render
        self.key = query(task)
        self.explicit = bool(re.fullmatch(r"[a-z]\w*(?:[A-Z]|_)\w+", self.key)
                             and re.search(r"(?<![\w./:])" + re.escape(self.key) + r"\b", task))
        self.seen = {}
        self.checked = False
        self.blocked = []
        self.finish = False

    def repeat(self, name, params):
        key = (name, json.dumps(params, sort_keys=True))
        if key not in self.seen:
            return None
        previous = self.seen[key]
        self.blocked.append(previous)
        self.finish = True
        return json.dumps({"duplicate_of_request": previous})

    def lookup(self):
        return self.key

    def matches(self, result, graph_lookup):
        return candidates(result["hits"], self.key, None if graph_lookup else self.render)

    def observe(self, rpc, calls, event, text):
        name, params = event["name"], event["arguments"]
        if event["error"]:
            if name == "code.read" and text == "unknown or expired context handle":
                self.seen[name, json.dumps(params, sort_keys=True)] = len(calls)
            return text
        if name == "code.context":
            # A newly issued handle can make a previously invalid read valid.
            self.seen = {key: value for key, value in self.seen.items() if key[0] != "code.read"}
        self.seen[name, json.dumps(params, sort_keys=True)] = len(calls)
        if self.checked or len(calls) >= 8 or "query" not in params:
            return text
        self.checked = True
        key = self.lookup()
        if not key or params["query"] == key:
            return text
        if name == "tool.search" and (self.explicit or not event.get("callable")):
            return text
        request = dict(name="code.search", arguments={"query": key})
        result = rpc("tools/call", request)
        error = bool(result.get("isError") or "error" in result)
        extra = dict(**request, origin="host", error=error, result_bytes=0)
        calls.append(extra)
        if error:
            return text
        self.seen["code.search", json.dumps(request["arguments"], sort_keys=True)] = len(calls)
        data = json.loads(result["content"][0]["text"])
        # Keep graph discovery short. Definition lookups benefit from the source body.
        graph_lookup = name == "tool.search" and params["query"] != "code.def"
        matches = self.matches(data, graph_lookup)
        if not matches:
            return text
        extra["symbols"] = [item["symbol"] for item in matches]
        # Keep tool output separate from the user message and the tool schemas.
        combined = json.dumps({"result": json.loads(text), "question_matches": matches},
                              ensure_ascii=False, separators=(",", ":"))
        event["result_bytes"] = len(json.dumps(json.loads(text), ensure_ascii=False,
                                              separators=(",", ":")).encode())
        extra["result_bytes"] = len(combined.encode()) - event["result_bytes"]
        return combined
