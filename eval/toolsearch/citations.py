"""Optional, read-only projection of MCP evidence for the retrieval probe."""
import json

from evidence import edge, location, project, sites


def cited_hit(hit):
    """Keep the definition, entry guard and later snippet at their own coordinates."""
    row = dict(symbol=hit["name"], definition=location(hit))
    for field in ("callers", "callees"):
        if hit.get(field):
            row[field] = [edge(e, field, hit["path"]) for row in hit[field][:6]
                          for e in sites(row, "call_line")]
            if len(hit[field]) > 6:
                row["hidden_" + field] = len(hit[field]) - 6
    lines = dict(enumerate(hit.get("opening_lines", []), hit["start"]))
    if hit.get("snippet_start"):
        lines.update(enumerate(hit.get("snippet", "").split("\n"), hit["snippet_start"]))
    visible = [(num, src.strip()) for num, src in sorted(lines.items()) if src.strip()]
    row["source"] = [
        f"{hit['path']}:{num}  {src[:200]}" + ("…" if len(src) > 200 else "")
        for num, src in visible[:32]
    ]
    if len(visible) > 32:
        row["hidden_lines"] = len(visible) - 32
    return row


def impact(data):
    """Resolve each traversal predecessor, never infer a depth from list order."""
    root = data["definitions"][0]
    rows = []
    for field in ("callers", "callees"):
        edges = [e for row in data[field] for e in sites(row)]
        symbols = {e["symbol"]["id"]: e["symbol"] for e in edges}
        for e in edges:
            depth = e.get("depth")
            if not depth:
                return None
            via = root if depth == 1 else symbols.get(e.get("via_id"))
            if via is None:
                return None
            caller, callee = (e["symbol"], via) if field == "callers" else (via, e["symbol"])
            site = f"{caller['path']}:{e['line']}" if e["line"] else "unknown"
            rows.append(
                f"depth {depth} | {site} | {caller['qualified']} -> {callee['qualified']} "
                f"| {e['resolution']} | confidence {e['confidence']}"
            )
    return dict(symbol=root["qualified"], definition=location(root), call_edges=rows)


def cite(name, args, text, error):
    if error:
        return text
    target = args.get("call") if name == "tool.search" else name
    if target not in {"code.search", "code.impact", "code.read"}:
        return project(name, args, text, error)
    data = json.loads(text)
    if target == "code.search":
        hits = data["hits"]
        result = dict(data, hits=[cited_hit(h) for h in hits[:3]],
                      hidden_hits=max(0, len(hits) - 3))
    elif target == "code.read":
        if "page_start" not in data:
            return text
        result = dict(data)
        result["text"] = "\n".join(
            f"{data['path']}:{n}  {line}"
            for n, line in enumerate(data["text"].split("\n"), data["page_start"])
        )
    elif len(data.get("definitions", [])) == 1:
        result = impact(data)
        if result is None:
            return text
    else:
        return text
    return json.dumps(result, ensure_ascii=False, separators=(",", ":"))
