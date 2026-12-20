"""Optional changes to one in-budget search and the evidence used for reporting."""
import re

from ground import Turn, candidates, query
from verify_citations import NAME


def source_path(path):
    return not re.search(
        r"(?:^|/)(?:dist|build|tests?|__tests__|coverage)/|\.(?:min|spec|test)\.", path)


def source_matches(hits, path=None):
    """An explicit path wins. Otherwise prefer a unique source over build copies."""
    if path:
        return [hit for hit in hits if hit["path"] == path]
    if len(hits) < 2:
        return hits
    production = [hit for hit in hits if source_path(hit["path"])]
    return production if len(production) == 1 else hits


def identifier(task):
    # A class-like filename (Parser.java) is not a qualified member.
    stripped = re.sub(r"[\w.-]+/[\w./-]+\.\w+", "", task)
    key = query(task)
    if stripped != task and "::" in key and re.search(r"\bdoes\s+", stripped):
        key = query(stripped)
    if "::" not in key and "/" not in key:
        # Single-word names and exported identifiers need not contain a case transition.
        word = re.search(rf"\b(?:does|directly calls?|who calls|callers of)\s+`?({NAME})\b", task)
        if word and word[1].lower() not in {"it", "he", "she", "they", "the", "a", "this", "that", "sites", "site", "graph"}:
            key = word[1]
    owner = re.search(r"\b[Ii]n ([A-Z]\w*[A-Z]\w*)[, ]", task)
    if owner and re.fullmatch(r"[a-z_]\w*", key):
        return owner[1] + "::" + key
    return key


def complete_function(hit):
    lines = hit.get("snippet", "").splitlines()
    return (hit.get("kind") == "function" and 0 < len(lines) <= 32
            and hit.get("snippet_start") == hit["start"]
            and hit.get("snippet_end") == hit["end"]
            and hit["end"] - hit["start"] + 1 == len(lines)
            and all(len(line) <= 200 for line in lines))


class FocusedTurn(Turn):
    """Never synthesize delegated operations or change the model's own arguments."""

    def __init__(self, task, render):
        super().__init__(task, render)
        self.task = task
        self.key = identifier(task)
        self.graph = bool(re.search(
            r"\b(graph|callers?|callees?|directly calls?|who calls|call sites?|upstream|outgoing|where is it called|impact)\b",
            task, re.I))
        self.multiple = bool(re.search(r"\b(trace|compare|methods|functions)\b", task, re.I))
        self.named = bool(re.fullmatch(NAME, self.key))
        paths = set(re.findall(r"[\w.-]+/[\w./-]+\.\w+", task))
        self.path = next(iter(paths)) if len(paths) == 1 else None
        self.direct = self.graph and bool(re.search(r"\bdirect(?:ly)?\b", task, re.I))
        if self.named and (not self.graph or self.direct):
            # Allow the existing one host lookup after successful discovery for
            # behavior and direct calls, even with a bare identifier.
            self.explicit = False

    def lookup(self):
        if self.path and self.named and not self.graph:
            return f"{self.path} {self.key}"
        return self.key

    def matches(self, result, graph_lookup):
        if result.get("stale"):
            return []
        hits = result["hits"]
        if not self.named or (self.graph and not self.direct):
            return super().matches(result, graph_lookup)
        exact = [h for h in hits if h["name"] == self.key or (
            "::" not in self.key and h["name"].split("::")[-1] == self.key)]
        selected = source_matches(exact, self.path)
        if not selected:
            return []
        if self.direct or self.path:
            return [self.render(selected[0])] if len(selected) == 1 else []
        if self.multiple:
            # A comparison can intentionally ask for same-name siblings.
            return candidates(hits, self.key, self.render)
        if len(exact) > 1:
            return [self.render(selected[0])] if len(selected) == 1 else []
        hit = exact[0]
        if complete_function(hit):
            # There is no remaining source gap for this single short function.
            self.finish = True
            hit = dict(hit, callers=[], callees=[])
        return [self.render(hit)]
