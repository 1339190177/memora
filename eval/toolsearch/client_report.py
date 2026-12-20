"""Render references without asking the model to select locations or graph edges."""
from collections import defaultdict
import html
import json
import re

from ground import query
from evidence import sites
from focused import source_path
from verify_citations import Evidence, FENCE, NAME, SITE, unique


def cell(value):
    """Keep untrusted repo and model text inside one Markdown cell."""
    text = " ".join(str(value).splitlines())
    return re.sub(r"([\\|`*_\[\]~])", r"\\\1", html.escape(text, quote=False))


def table(columns, rows):
    return ["|" + "|".join(map(cell, columns)) + "|",
            "|" + "---|" * len(columns),
            *["|" + "|".join(cell(row[key]) for key in columns) + "|" for row in rows]]


def explanation(answer, task=None):
    """Keep prose only. Never promote a model-supplied citation into evidence."""
    prose = FENCE.sub("\n", answer or "")
    sentences = []
    for text in re.split(r"\n|(?<=[.!?])\s+", prose):
        text = text.strip()
        text = re.sub(r" from (?:the )?[`\w./-]+ file,? (?:at )?line \d+\.$", ".", text)
        # Drop a leading location clause without losing the return behavior.
        text = re.sub(r"^It is defined in `?[\w./-]+:\d+`? and (?=returns?\b)", "It ", text)
        if task:
            # Remove a numeric attribution, keeping the original subject
            # and predicate. Unrecognized paths and citations still fail below.
            text = re.sub(r"\s+is defined (?:at|on) lines? \d+(?:[-–]\d+)? and "
                          r"(?=(?:returns?|sets?|checks?|calls?|delegates?|stores?)\b)",
                          " ", text, flags=re.I)
            text = re.sub(r",? as (?:shown|specified|defined) (?:on|at) line \d+(?=\.)",
                          "", text, flags=re.I)
        heading = bool(re.search(r"\binitializes? [^:]+ as follows:$", text))
        if not re.search(r"[a-zA-Z]", text) or (text.endswith(":") and not heading) or text.startswith(("{", "[", "|")):
            continue
        if SITE.search(text) or re.search(
                r"[\w.-]+/[\w./-]+\.\w+|\b\w+\.\w+ file\b|code\.\w+|tool\.\w+|"
                r"\b(?:callers?|call sites?|resolution|confidence|depth|defined|"
                r"definition|called (?:by|in)|function calls?)\b|->|→", text, re.I):
            continue
        text = re.sub(r"\s*\(line \d+\)| (?:at|on) line \d+", "", text, flags=re.I)
        if re.search(r"\blines?\s+\d", text, re.I) or text in sentences:
            continue
        sentences.append(text)
    # Keep complete sentences in their original order. On verbose turns favor
    # conditional behavior over boilerplate. Never generate a new claim.
    selected = []
    remaining = 64
    priority = re.compile(r"\b(if|when|returns?|asserts?|unless|otherwise)\b", re.I)
    # Prefer clauses about requested outcomes over generic return types.
    # Matching only affects order within the budget, never sentence content.
    terms = set(re.findall(r"\b\w{4,}\b", (task or "").lower()))

    def rank(item):
        sentence = item[1]
        if terms:
            subjects = re.findall(r"\b(\w+)`?\s+(?:is|are|becomes?|returns?|sets?|stores?)\b",
                                  sentence.lower())
            if terms.intersection(subjects) or re.search(
                    r"\b(if|when|unless|otherwise)\b", sentence, re.I):
                return 0
        return 1 if priority.search(sentence) else 2

    for index, text in sorted(enumerate(sentences), key=rank):
        size = len(text.split())
        if size <= remaining:
            selected.append((index, text))
            remaining -= size
    return " ".join(text for _, text in sorted(selected))


def wanted(task, definitions, key=None):
    """Resolve question identifiers against observed definitions, never the answer."""
    override = key
    key = key or query(task)
    paths = set(re.findall(r"[\w.-]+/(?:[\w./-]+)\.\w+", task))
    if paths:
        matches = [(name, site) for name, sites in definitions.items() for site in sites
                   if site.rsplit(":", 1)[0] in paths and (name == key or name.split("::")[-1] == key)]
        return matches if len(matches) == 1 else []
    if not re.fullmatch(NAME, key):
        return []
    qualified = task.replace(".", "::")
    exact = [name for name in definitions if re.search(
        rf"(?<![\w:]){re.escape(name)}(?!\w)", qualified)]
    if "::" in key:
        if override and key in definitions and key not in exact:
            exact.append(key)
        if key not in exact:
            return []
        exact = [name for name in exact if "::" in name]
        if re.search(r"\b(trace|compare)\b", task, re.I):
            root = unique(definitions[key])
            if root:
                exact += [name for name, sites in definitions.items()
                          if name.endswith("::" + key.split("::")[-1])
                          and any(s.rsplit(":", 1)[0] == root.rsplit(":", 1)[0] for s in sites)]
    elif re.fullmatch(r"\w+", key):
        exact = [name for name in definitions if name.split("::")[-1] == key]
    # If an owner is explicitly given, do not substitute a similarly named
    # method from another class. A top-level function has no owner to check.
    owner = re.search(r"\b[Ii]n ([A-Z]\w*[A-Z]\w*)[, ]", task)
    if owner and "::" not in key:
        exact = [n for n in exact if "::" not in n or n.split("::")[-2] == owner[1]]
    selected = []
    for name in dict.fromkeys(exact):
        locations = definitions[name]
        if override and len(locations) > 1:
            locations = [loc for loc in locations if source_path(loc.rsplit(":", 1)[0])]
        site = unique(locations)
        if site:
            selected.append((name, site))
    if len(selected) > 1 and not re.search(r"\b(trace|compare|both|methods|functions)\b", task, re.I):
        return []
    return selected


class ReportEvidence(Evidence):
    """One instance per turn. Only successful projections enter this index."""

    def __init__(self):
        super().__init__()
        self.rows = defaultdict(set)
        self.focus = None
        self.handles = {}
        self.links = defaultdict(list)
        self.indexed = defaultdict(list)

    def line(self, site, text):
        super().line(site, text)
        if self.focus:
            self.rows[self.focus].add(site)

    def hit(self, hit):
        site = hit.get("definition") or f"{hit['file']}:{hit['line']}"
        self.focus = (hit["symbol"], site)
        super().hit(hit)
        for field in ("callers", "callees"):
            for e in hit.get(field, []):
                if not e.get("call_site"):
                    continue
                root = hit["symbol"]
                incoming = field == "callers"
                caller, callee = (e["symbol"], root) if incoming else (root, e["symbol"])
                self.links[self.focus].append(dict(
                    direction=field, depth=1, caller=caller, callee=callee,
                    site=e["call_site"], destination=site.rsplit(":", 1)[0] if incoming else e["file"],
                    chain=[caller, callee], col=e.get("col"),
                    resolution=e.get("resolution"), confidence=e.get("confidence")))
        self.focus = None

    def observe(self, name, args, text):
        super().observe(name, args, text)
        payload = json.loads(text)
        data = payload.get("result", payload)
        target = args.get("call") if name == "tool.search" else name
        if target == "code.context":
            self.handles.clear()
            for entry in data["entries"]:
                if "location" not in entry:
                    continue
                path, _, start = entry["location"].rpartition(":")
                names = [s.rpartition(":")[0] for s in entry.get("symbols", [])
                         if s.rpartition(":")[2] == start]
                symbol = unique(names)
                if symbol:
                    self.handles[entry["handle"]] = (symbol, path, int(start), entry["end"])
        if target == "code.read" and "page_start" in data:
            found = self.handles.get(args.get("handle"))
            if not found or found[1:] != (data["path"], data["start"], data["end"]):
                return
            symbol, path, start, end = found
            site = f"{path}:{start}"
            self.definitions[symbol].add(site)
            last = data["text"].count("\n")
            for i in range(last + 1):
                number = data["page_start"] + i
                coord = f"{path}:{number}"
                if (i == 0 and data.get("offset")) or (
                        i == last and data.get("next_offset")):
                    continue  # Partial pages may start or end mid-line.
                if start <= number <= end and coord in self.bodies:
                    self.rows[symbol, site].add(coord)

    def resolved(self, target, data):
        """Use typed endpoints from this successful grant, never parse display arrows."""
        if target not in {"code.explain", "code.impact"} or len(data.get("definitions", [])) != 1:
            return
        root = data["definitions"][0]
        ref = (root["qualified"], f"{root['path']}:{root['start']}")
        result = []
        for direction in ("callers", "callees"):
            edges = data[direction]
            parents = {root["id"]: (0, root, [root["qualified"]])}
            for e in sorted(edges, key=lambda x: x.get("depth", 0)):
                if not e.get("depth"):
                    continue
                depth = e["depth"]
                parent = parents.get(e.get("via_id") if depth > 1 else root["id"])
                node = e["symbol"]
                if not parent or parent[0] != depth - 1 or not e["line"] or node["id"] in parents:
                    continue
                chain = ([node["qualified"]] + parent[2] if direction == "callers"
                         else parent[2] + [node["qualified"]])
                parents[node["id"]] = (depth, node, chain)
                a, b = (node, parent[1]) if direction == "callers" else (parent[1], node)
                for site in sites(e):
                    result.append(dict(direction=direction, depth=depth, chain=chain, caller=a["qualified"],
                                       callee=b["qualified"], site=f"{a['path']}:{site['line']}",
                                       destination=b["path"], resolution=site["resolution"],
                                       confidence=site["confidence"], col=site.get("col")))
        if result not in self.indexed[ref]:
            self.indexed[ref].append(result)

    def reference_rows(self, ref, limit):
        symbol, definition = ref
        signature = unique(self.bodies.get(definition, ())) if definition in self.rows[ref] else None
        rows = [dict(symbol=symbol, site=definition, evidence=signature or "definition")]
        if not limit:
            return rows, 0
        omitted = 0
        for site in sorted(self.rows[ref] - {definition}, key=lambda s: int(s.rsplit(":", 1)[1])):
            body = unique(self.bodies.get(site, ()))
            if not body or not re.search(r"\w", body) or body.startswith(("//", "/*", "* ")):
                continue
            if len(rows) <= limit:
                rows.append(dict(symbol=symbol, site=site, evidence=body))
            else:
                omitted += 1
        return rows, omitted

    def call_rows(self, refs, direction, in_scope, direct):
        """Prefer typed graph results. Abstain on disagreeing traversals."""
        edges = []
        for ref in refs:
            groups = self.indexed.get(ref, [])
            if len(groups) > 1:
                continue
            for edge in groups[0] if groups else self.links[ref]:
                if edge["direction"] != direction or (direct and edge["depth"] > 1):
                    continue
                if in_scope(edge["site"]) and in_scope(edge["destination"]) and edge not in edges:
                    edges.append(edge)
        return edges

    def render(self, task, answer, key=None, *, prioritize=False):
        refs = wanted(task, self.definitions, key)
        production = re.search(r"\bproduction\b|exclud\w* (?:tests|generated|bundles)", task, re.I)

        def in_scope(path):
            return not production or not re.search(r"(?:^|/)(?:dist|build|tests?|__tests__)/", path)

        refs = [(name, site) for name, site in refs if in_scope(site)]
        direction = None
        if re.search(r"\b(outgoing|callees?)\b", task, re.I):
            direction = "callees"
        elif re.search(r"\b(callers?|upstream|directly call|who calls|call sites?|where is it called)\b", task, re.I):
            direction = "callers"
        graph_only = direction and not re.search(r"\b(what happens|condition|when|return|why)\b", task, re.I)
        behavior = "" if graph_only else explanation(answer, task if prioritize else None)
        citations, omitted = [], 0
        limit = 0 if graph_only else (8 if len(refs) == 1 else 4)
        for ref in refs:
            rows, skipped = self.reference_rows(ref, limit)
            citations.extend(rows)
            omitted += skipped
        direct = re.search(r"\bdirect(?:ly)?\b", task, re.I)
        edges = self.call_rows(refs, direction, in_scope, direct) if direction else []
        return format_report(task, direction, graph_only, behavior, citations, edges, omitted)


def format_report(task, direction, graph_only, behavior, citations, edges, omitted):
    lines = []
    if behavior:
        lines.extend(["### Model explanation", cell(behavior), ""])
    if citations:
        lines.extend(["### Source references", *table(("symbol", "site", "evidence"), citations)])
    if omitted:
        lines.append(f"\n{omitted} additional source lines omitted.")
    if edges:
        columns = ("col",) if any(e.get("col") for e in edges) else ()
        lines.extend(["", "### Indexed calls", *table(
            ("depth", "chain", "caller", "site", *columns, "destination", "resolution", "confidence"),
            [dict(e, col=e.get("col") or "", chain=" → ".join(e["chain"])) for e in edges])])
    if not citations or (direction and not edges):
        lines.append("Insufficient evidence for the requested references.")
    elif direction and re.search(r"\b(?:two hops|depth (?:2|two))\b", task, re.I) and not any(
            e["depth"] >= 2 for e in edges):
        lines.append("\nNo second hop was verified.")
    if not graph_only and not behavior:
        lines.append("No behavior explanation available.")
    return dict(behavior=behavior, citations=citations, calls=edges, omitted=omitted, markdown="\n".join(lines))
