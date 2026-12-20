"""Compact successful code results after staged discovery. No additional reads."""
import json


def location(item):
    return f"{item['path']}:{item['start']}"


def sites(row, line="line"):
    """Expand only the server's typed sites, which already include the primary."""
    if not row.get("call_sites"):
        yield row
        return
    for site in row["call_sites"]:
        if site.get("line"):
            yield dict(row, **{line: site["line"]}, col=site["col"],
                       resolution=site["resolution"], confidence=site["confidence"])


def edge(row, field, root):
    line = row.get("call_line")
    site = row["path"] if field == "callers" else root
    return dict(symbol=row["name"], file=row["path"],
                call_site=f"{site}:{line}" if line else None,
                **({"col": row["col"]} if row.get("col") else {}),
                resolution=row.get("resolution"), confidence=row.get("confidence"))


def numbered(text, first):
    return "\n".join(f"{i} {line}" for i, line in enumerate(text.split("\n"), first))


def project(name, args, text, error):
    if error:
        return text
    target = args.get("call") if name == "tool.search" else name
    if target not in {"code.context", "code.search", "code.read", "code.explain"}:
        return text
    data = json.loads(text)
    if target == "code.context":
        entries = data["entries"]
        if any(item.get("excerpt") for item in entries):
            return text
        data["entries"] = [
            dict(location=location(item), end=item["end"], handle=item["handle"],
                 symbols=[f"{s['name']}:{s['start']}" for s in item.get("outline", [])])
            for item in entries[:3]
        ]
        data["hidden_entries"] = len(entries) - len(data["entries"])
    elif target == "code.read":
        if data["offset"] != 0:
            return text
        data["text"] = numbered(data["text"], data["start"])
    elif target == "code.search":
        hits = data["hits"]
        data["hits"] = []
        for hit in hits[:4]:
            row = dict(symbol=hit["name"], definition=location(hit))
            for field in ("callers", "callees"):
                if hit.get(field):
                    row[field] = [edge(e, field, hit["path"]) for e in hit[field]]
            if hit.get("snippet") and hit.get("snippet_start"):
                row["source"] = numbered(hit["snippet"], hit["snippet_start"])
            data["hits"].append(row)
        data["hidden_hits"] = len(hits) - len(data["hits"])
    elif target == "code.explain" and len(data.get("definitions", [])) == 1:
        item = data["definitions"][0]
        outgoing = [dict(callee=e["symbol"]["qualified"], destination=e["symbol"]["path"],
                         call_line=e["line"], confidence=e["confidence"], resolution=e["resolution"])
                    for row in data["callees"] for e in sites(row)]
        incoming = [dict(caller=e["symbol"]["qualified"],
                         file=e["symbol"]["path"], call_line=e["line"],
                         confidence=e["confidence"], resolution=e["resolution"])
                    for row in data["callers"] for e in sites(row)]
        data = dict(definition=item["qualified"], location=location(item),
                    outgoing_calls=outgoing, direct_call_sites=incoming)
    else:
        return text
    return json.dumps(data, ensure_ascii=False, separators=(",", ":"))
