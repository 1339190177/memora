# Code-only MCP contract

The plugin starts `memora --project . mcp --code-only`. This catalog has three direct reads. It has no discovery, paging via `code.read`, or general graph traversal. Use local source or the CLI for those missing reads. If a different host exposes different tools, inspect its live schema first.

| Tool | Required | Optional | Evidence to inspect |
| --- | --- | --- | --- |
| `code.context` | `query` string | none | `targets`, `related_definitions`, `relevant_tests` |
| `code.search` | `query` string | `limit` integer (default 8), `full` boolean (default false) | `hits`, including collapsed alternatives when present |
| `code.def` | `symbol` string | `file`, `revision`, `path_rules` | `definitions`, qualified name, signature and location |

Use repository-relative paths. Omit unused fields. Extra fields such as `pattern`, `path` and `project` are rejected. Names in the host may carry a server prefix.

- Restrict a duplicate definition to one file with `{"symbol":"open","file":"src/store.ts"}`.
- Inspect suppressed methods, repeated snippets or generated matches only when needed with `{"query":"ledger append","limit":4,"full":true}`. This restores alternatives. It does not fetch a whole function.
- Filter a committed definition with `{"symbol":"open","revision":"HEAD","path_rules":{"exclude":["vendor/**"],"include":["vendor/adapters/**"]}}`. These are ordered Gitignore-style exclusions followed by re-inclusions, valid only with a committed revision. For current files, use `file` or inspect returned paths.

A definition's `start` and `end` can exceed the text actually returned. Check `snippet_start`, `snippet_end` and any omitted sections before citing a line. A hit with only a signature establishes location. Read the body to establish behavior. When the host spills a large result to an output file, inspect that result or narrow the request.

`omitted_ranges` contains inclusive line pairs within the enclosing symbol that this particular excerpt leaves out. Another result may already cover them. Merge ranges only within the same file and revision. Working-tree definitions may be single-line previews. An absent gap list alone never certifies completeness. For a local file use the host's line reader with offset and limit, and check the returned boundaries.
