"""Optional changes to one in-budget search and the evidence used for reporting."""
import re

from ground import Turn, candidates, query
from verify_citations import NAME


def identifier(task):
    key = query(task)
    if "::" not in key and "/" not in key and not re.search(r"[\w.-]+/[\w./-]+\.\w+", task):
        # Single-word names and exported identifiers need not contain a case transition.
        word = re.search(rf"\b(?:does|directly calls?|who calls|callers of)\s+`?({NAME})\b", task)
        if word and word[1].lower() not in {"it", "he", "she", "they", "the", "a", "this", "that", "sites", "site", "graph"}:
            key = word[1]
    owner = re.search(r"\b[Ii]n ([A-Z]\w*[A-Z]\w*)[, ]", task)
    if owner and re.fullmatch(r"[a-z_]\w*", key):
        return owner[1] + "::" + key
    return key


class FocusedTurn(Turn):
    """Never synthesize delegated operations or change the model's own arguments."""

    def __init__(self, task, render):
        super().__init__(task, render)
        self.task = task
        self.key = identifier(task)
        self.graph = bool(re.search(
            r"\b(graph|callers?|callees?|directly calls?|who calls|call sites?|upstream|outgoing|where is it called|impact)\b",
            task, re.I))
        self.named = bool(re.fullmatch(NAME, self.key))
        if self.named and not self.graph:
            # Allow the existing one host lookup after successful discovery for
            # a behavior question, even if it already contains a bare identifier.
            self.explicit = False

    def matches(self, result, graph_lookup):
        if result.get("stale"):
            return []
        hits = result["hits"]
        if self.graph and self.named and graph_lookup and re.search(r"\bdirect(?:ly)?\b", self.task):
            roots = [hit for hit in hits if hit["name"] == self.key]
            if len(roots) == 1:
                return [self.render(roots[0])]
        if not self.named or self.graph:
            return super().matches(result, graph_lookup)
        exact = [h for h in hits if h["name"] == self.key or (
            "::" not in self.key and h["name"].split("::")[-1] == self.key)]
        if not exact:
            return []
        if re.search(r"\b(trace|compare|methods|functions)\b", self.task, re.I):
            return candidates(hits, self.key, self.render)
        if len(exact) != 1:
            return []
        hit = exact[0]
        if (hit.get("kind") == "function" and hit.get("snippet_start") == hit["start"]
                and hit.get("snippet_end") == hit["end"]
                and hit["end"] - hit["start"] + 1 == len(hit["snippet"].splitlines()) <= 32
                and all(len(line) <= 200 for line in hit["snippet"].splitlines())):
            # There is no remaining source gap for this single short function.
            self.finish = True
            hit = dict(hit, callers=[], callees=[])
        return [self.render(hit)]
