"""Narrow later search results using the exact source already shown this turn."""
import json

from citations import cited_hit


def select_search(text, roots):
    """Keep targets and one-hop call sites. Never match on bare names alone."""
    data = json.loads(text)
    if data.get("stale"):
        return None
    leaves = {name.rsplit("::", 1)[-1] for name, _ in roots}
    targets, peers = [], []
    for hit in data["hits"]:
        if roots.get((hit["name"], hit["path"])) == (hit["start"], hit["end"]):
            targets.append(cited_hit(hit))
            continue
        # Never present a same-name alternative as another target. Its
        # typed edge, if present on the selected hit, remains intact.
        if hit["name"].rsplit("::", 1)[-1] in leaves:
            continue
        row = cited_hit(hit)
        peer = dict(symbol=row["symbol"], definition=row["definition"])
        for field in ("callers", "callees"):
            edges = []
            for edge in row.get(field, []):
                if not edge["call_site"]:
                    continue
                path, line = edge["call_site"].rsplit(":", 1)
                key = edge["symbol"], edge["file"]
                if key not in roots or not line.isdecimal():
                    continue
                start, end = roots[key]
                if field == "callers":
                    if path != edge["file"] or not start <= int(line) <= end:
                        continue
                elif path != hit["path"] or not hit["start"] <= int(line) <= hit["end"]:
                    continue
                edges.append(edge)
            if edges:
                peer[field] = edges
        if "callees" in peer or "callers" in peer:
            # The call site is relevant, the rest of a helper's body need
            # not describe the behavior of the function being explained.
            sites = {e["call_site"] for e in peer.get("callees", [])}
            peer["source"] = [s for s in row["source"] if s.partition("  ")[0] in sites]
            peers.append(peer)
    kept = (targets + peers)[:3]
    data.update(hits=kept, hidden_hits=len(data["hits"]) - len(kept))
    return json.dumps(data, ensure_ascii=False, separators=(",", ":"))
