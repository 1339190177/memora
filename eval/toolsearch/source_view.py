"""Optional final tool view. Project only complete, selected MCP source."""
from collections import defaultdict
import re

from client_report import wanted
from focused import FocusedTurn, complete_function
from verify_citations import NAME, PATH


def source_text(hit):
    # Preserve indentation and blank lines. Do not annotate or interpret statements.
    lines = (f"{i:>4} | {line}" for i, line in enumerate(hit["snippet"].splitlines(), hit["start"]))
    return "\n".join([hit["path"], hit["name"], *lines])


class SourceTurn(FocusedTurn):
    def __init__(self, task, render):
        super().__init__(task, render)
        self.pending = None
        self.projected = False
        self.roots = {}

    def matches(self, result, graph_lookup):
        matches = super().matches(result, graph_lookup)
        if not matches or not self.named or self.graph or self.projected:
            return matches
        # Match by both definition and owner. Never take a symbol from the model.
        definitions = defaultdict(set)
        by_ref = defaultdict(list)
        for hit in result["hits"]:
            by_ref[hit["name"], f"{hit['path']}:{hit['start']}"].append(hit)
        for row in matches:
            definitions[row["symbol"]].add(row["definition"])
        refs = wanted(self.task, definitions, self.key)
        if not refs or any(len(by_ref[ref]) != 1 for ref in refs):
            return matches
        if self.multiple and len(refs) < 2:
            return matches
        hits = [by_ref[ref][0] for ref in refs]
        if not all(complete_function(h) and re.fullmatch(NAME, h["name"])
                   and re.fullmatch(PATH, h["path"]) for h in hits):
            return matches
        self.roots = {(h["name"], h["path"]): (h["start"], h["end"]) for h in hits}
        self.pending = "\n\n".join(map(source_text, hits))
        self.finish = True
        # The citation ledger sees only the exact definitions and source shown.
        return [self.render(dict(h, callers=[], callees=[], opening_lines=[])) for h in hits]

    def take_view(self, evidence, matches):
        for row in matches:
            evidence.hit(row)
        text, self.pending = self.pending, None
        self.projected = True
        return text


def without_attributions(answer, refs):
    """Drop inline file attributions only for paths already in this turn's report."""
    paths = {row["site"].rsplit(":", 1)[0] for row in refs}
    for path in sorted(paths, key=len, reverse=True):
        if re.fullmatch(PATH, path):
            answer = re.sub(
                rf" +in +(?:the +)?(?:file +)?`?{re.escape(path)}(?::\d+)?`?(?: +file)?(?= +\w)",
                "", answer)
    return answer
