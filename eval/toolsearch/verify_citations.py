"""Turn-local citation checks over successful, model-visible MCP results only."""
from collections import defaultdict
import json
import re


PATH = r"[\w@+-][\w@./+-]*\.\w+"
SITE = re.compile(rf"(?<![\w./-])(?P<file>{PATH})(?P<sep>[:#]L?|`?(?: file)?[, (]+(?:at )?line )(?P<line>\d+)\b")
NAME = r"[A-Za-z_]\w*(?:::\w+)*"
PAIR = re.compile(rf"(?<![\w.:])(`?{NAME}`?) (->|→|calls) (`?{NAME}`?)(?![\w:]|\.\w)")
PASSIVE = re.compile(rf"`({NAME})` is (?:directly )?called by `({NAME})`")
CALLER = re.compile(rf"caller of `({NAME})` is `({NAME})`")
LINK = re.compile(rf"`?({PATH}:\d+)`? (?:->|→) `?({NAME})`?")
DEF = re.compile(rf"(?:definition of `({NAME})`|`({NAME})`(?: method| function)? is defined)")

FENCE = re.compile(r"```[^\n]*\n(.*?)```", re.S)
INLINE = re.compile(r"`([^`\n]+)`")


def relations(fragment):
    for pair in PAIR.finditer(fragment):
        if pair[2] == "calls" and not (pair[1].startswith("`") and pair[3].startswith("`")):
            continue
        yield pair[0], pair[1].strip("`"), pair[3].strip("`")
    for pattern in (PASSIVE, CALLER):
        for match in pattern.finditer(fragment):
            yield match[0], match[2], match[1]


def unique(items):
    values = set(items)
    return next(iter(values)) if len(values) == 1 else None


class Evidence:
    def __init__(self):
        self.lines = defaultdict(set)
        self.bodies = defaultdict(set)
        self.definitions = defaultdict(set)
        self.graphs = []
        self.direct = []
        self.destinations = set()
        self.known = set()

    def line(self, site, text):
        self.known.add(site)
        text = text.strip()
        if text and not text.endswith("…"):
            self.lines[text].add(site)
            self.bodies[site].add(text)

    def hit(self, hit):
        definition = hit.get("definition") or f"{hit['file']}:{hit['line']}"
        self.definitions[hit["symbol"]].add(definition)
        self.known.add(definition)
        path = definition.rsplit(":", 1)[0]
        for field in ("callers", "callees"):
            for e in hit.get(field, []):
                if not e.get("call_site"):
                    continue
                a, b = hit["symbol"], e["symbol"]
                caller, callee = (b, a) if field == "callers" else (a, b)
                self.direct.append(dict(caller=caller, callee=callee, site=e["call_site"],
                                        resolution=e.get("resolution"), confidence=e.get("confidence")))
                self.known.add(e["call_site"])
        for row in hit.get("source", []):
            if "file" in hit:
                number, _, body = row.partition(" ")
                if number.isdecimal() and len(body) < 200:
                    self.line(f"{path}:{number}", body)
            else:
                site, _, body = row.partition("  ")
                if site.rpartition(":")[0] == path and site.rpartition(":")[2].isdecimal():
                    self.line(site, body)

    def observe(self, name, args, text):
        """The caller supplies only successful projections from this connection."""
        result = json.loads(text)
        data = result.get("result", result)
        if not data.get("stale"):
            for h in result.get("question_matches", []):
                self.hit(h)
        target = args.get("call") if name == "tool.search" else name
        if target == "code.search" and not data.get("stale"):
            for h in data["hits"]:
                self.hit(h)
        if target == "code.read" and "page_start" in data:
            for n, row in enumerate(data["text"].split("\n"), data["page_start"]):
                site = f"{data['path']}:{n}"
                if row.startswith(site + "  "):
                    self.line(site, row[len(site)+2:])
        if target == "code.def" and len(data.get("definitions", [])) == 1:
            item = data["definitions"][0]
            site = f"{item['path']}:{item['start']}"
            self.definitions[item["qualified"]].add(site)
            self.known.add(site)
        if target == "code.explain" and "direct_call_sites" in data:
            root = data["definition"]
            path = data["location"].rsplit(":", 1)[0]
            edges = []
            for e in data["direct_call_sites"]:
                self.edge(edges, e["caller"], root, e["file"], e, 1)
            for e in data["outgoing_calls"]:
                self.edge(edges, root, e["callee"], path, e, 1)
                self.destinations.add((e["callee"], e["destination"], str(e["call_line"])))
            self.graph(root, data["location"], edges)
        if target == "code.impact" and "call_edges" in data:
            edges = []
            for row in data["call_edges"]:
                match = re.fullmatch(
                    rf"depth (\d+) \| ({PATH}:\d+) \| ({NAME}) -> ({NAME}) "
                    r"\| (\w+) \| confidence (\d+(?:\.\d+)?|None)", row)
                if not match:
                    return
                depth, site, caller, callee, resolution, score = match.groups()
                edges.append(dict(caller=caller, callee=callee, site=site, depth=int(depth),
                                  resolution=resolution, confidence=score))
            self.graph(data["symbol"], data["definition"], edges)

    @staticmethod
    def edge(edges, caller, callee, path, row, depth):
        if row["call_line"]:
            edges.append(dict(caller=caller, callee=callee, site=f"{path}:{row['call_line']}",
                              depth=depth, resolution=row["resolution"], confidence=row["confidence"]))

    def graph(self, name, site, edges):
        self.known.add(site)
        self.definitions[name].add(site)
        self.known.update(e["site"] for e in edges)
        if edges and edges not in self.graphs:
            self.graphs.append(edges)

    def review(self, answer):
        """Review supported citation forms. No flags does not certify an answer."""
        edits, flags, quotes = [], [], {}
        fenced = list(FENCE.finditer(answer))
        # Do not rewrite source code examples or let examples assert graph edges.
        plain = FENCE.sub(lambda m: " " * len(m[0]), answer)
        for block in fenced:
            for line in block[1].splitlines():
                self.quote(line.strip(), quotes)
        definitions = {}
        for m in INLINE.finditer(plain):
            self.quote(m[1], quotes)
            symbol = m[1].replace(".", "::")
            site = unique(self.definitions.get(symbol, ()))
            if site:
                definitions[symbol] = site
        edges = self.direct + [e for group in self.graphs for e in group]
        graph = self.graph_for(plain)
        depths = {e["depth"] for e in graph if "depth" in e}
        if len(depths) > 1 and re.search(
                r"(?i)(these|all) (edges|callers|calls) (?:are |have ).*?\bdepth (?:\d+|one|two|three|four)\b", plain):
            flags.append(dict(claim="group depth", reason="different observed depths"))
        for link in LINK.finditer(plain):
            if not any((e["site"], e["callee"]) == link.groups() for e in edges):
                flags.append(dict(claim=link[0], reason="unsupported call site"))
        for line in re.finditer(r"[^\n]+", plain):
            fragment = line[0]
            links = []
            for claim, a, b in relations(fragment):
                sites = {e["site"] for e in edges if (e["caller"], e["callee"]) == (a, b)}
                if not sites:
                    flags.append(dict(claim=claim, reason="unsupported edge"))
                links.append(sites)
            locations = list(SITE.finditer(fragment))
            if len(locations) == 1:
                loc = locations[0]
                site = f"{loc['file']}:{loc['line']}"
                self.check_edge_fields(fragment, [e for e in graph if e["site"] == site], flags)
            for m in locations:
                start, end = line.start() + m.start(), line.start() + m.end()
                site = f"{m['file']}:{m['line']}"
                if any((q[1], m["file"], m["line"]) in self.destinations
                       for q in INLINE.finditer(fragment)):
                    # A destination file beside an outgoing call line is not a source citation.
                    continue
                if len(locations) == 1:
                    expected = self.anchor(fragment, links, fenced, answer, end, site)
                else:
                    expected = None
                if expected and expected != site and re.fullmatch(rf"{PATH}:\d+", expected):
                    path, number = expected.rsplit(":", 1)
                    edits.append((start, end, path + m["sep"] + number))
                elif site not in self.known:
                    flags.append(dict(claim=site, reason="location not observed"))
                elif not expected:
                    flags.append(dict(claim=site, reason="location only, claim unchecked"))
        corrected = answer
        for start, end, replacement in reversed(edits):
            corrected = corrected[:start] + replacement + corrected[end:]
        changes = [dict(before=answer[a:b], after=c) for a, b, c in edits]
        return dict(text=corrected, changes=changes, unresolved=flags, quotations=quotes,
                    definitions=definitions, graph=self.graph_for(FENCE.sub("", corrected)) if changes else graph)

    def anchor(self, fragment, links, fenced, answer, end, site):
        """A unique positive match does not disprove an unseen occurrence elsewhere."""
        # Do not associate a citation with a different sentence on the same line.
        if len(links) > 1 or re.search(r"[.!?]\s+\S", fragment):
            return None
        candidates = list(links)
        for definition in DEF.finditer(fragment):
            symbol = definition[1] or definition[2]
            candidates.append(self.definitions.get(symbol, set()))
        for link in LINK.finditer(fragment):
            candidates.append({e["site"] for group in self.graphs for e in group
                               if (e["site"], e["callee"]) == link.groups()})
        snippets = [q[1] for q in INLINE.finditer(fragment)
                    if len(q[1]) >= 6 and re.search(r"[^\w ]", q[1])
                    and not re.fullmatch(NAME, q[1]) and not re.fullmatch(PATH, q[1])
                    and not SITE.fullmatch(q[1])]
        for block in fenced:
            if end <= block.start() and re.fullmatch(r"[`:.\s]*", answer[end:block.start()]):
                body = block[1].strip()
                if "\n" not in body and len(body) >= 3:
                    snippets.append(body)
                break
        for body in snippets:
            matches = self.lines.get(body, set())
            if site in matches:
                candidates.append({site})
                continue
            # The same statement may occur in an unseen part of the file.
            # Require the cited line itself to contradict the quotation.
            if len(self.bodies.get(site, ())) != 1:
                return None
            candidates.append(matches)
        if not candidates or any(len(options) != 1 for options in candidates):
            return None
        expected = unique(next(iter(options)) for options in candidates)
        if expected and ".." not in expected.split("/") and len(self.bodies.get(expected, ())) <= 1:
            return expected
        return None

    def quote(self, text, quotes):
        if len(text) >= 6 and re.search(r"[^\w ]", text):
            site = unique(self.lines.get(text, ()))
            if site and len(self.bodies[site]) == 1:
                quotes[text] = site

    def graph_for(self, plain):
        # Offer the indexed edges separately. Never endorse the prose surrounding a site.
        sites = {f"{m['file']}:{m['line']}" for m in SITE.finditer(plain)}
        relevant = [edges for edges in self.graphs
                    if any(e["site"] in sites for e in edges)]
        if relevant:
            return [e for e in relevant[0] if e["site"] in sites] if len(relevant) == 1 else []
        # A search result may also contain direct edges. Do not infer traversal
        # depth or select a different call that happens to share the same line.
        mentioned = {m[1] for m in INLINE.finditer(plain)}
        found = []
        for e in self.direct:
            if e["site"] in sites and {e["caller"], e["callee"]} <= mentioned and e not in found:
                found.append(e)
        return found

    @staticmethod
    def check_edge_fields(fragment, edges, flags):
        if len(edges) != 1:
            return
        edge = edges[0]
        patterns = {"confidence": r"(\d+(?:\.\d+)?)", "depth": r"(\d+)",
                    "resolution": r"(\w+_\w+)"}
        for field, value in patterns.items():
            match = re.search(rf"\b{field}[:= ]+\s*`?{value}", fragment, re.I)
            observed = edge.get(field)
            if not match or observed is None or observed == "None":
                continue
            if field == "resolution":
                ok = match[1] == observed
            else:
                ok = float(match[1]) == float(observed)
            if not ok:
                flags.append(dict(claim=match[0], reason=f"indexed {field} is {observed}"))
