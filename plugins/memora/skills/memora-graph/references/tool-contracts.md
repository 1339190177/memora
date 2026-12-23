# Code-only MCP contract

The bundled plugin starts `memora --project . mcp --code-only`. The host's live tool definitions determine which reads are available, how names are prefixed, which arguments are required and what defaults apply. Use repository-relative paths and omit unused fields. For an unavailable read, local source or the CLI may provide the same evidence.

| Read | Evidence to inspect |
| --- | --- |
| `code.context` | `targets`, `related_definitions`, `relevant_tests` |
| `code.search` | `hits`, including collapsed alternatives when present |
| `code.def` | `definitions`, qualified name, signature and location |

Use `file` to disambiguate a definition. On committed revisions, `path_rules` supports ordered Gitignore-style exclusions followed by re-inclusions. For a working tree, inspect returned paths or use `file`.

With `code.search`, `full=true` restores collapsed alternatives. Excerpts can still be incomplete.

A definition's `start` and `end` can exceed the text actually returned. Check `snippet_start`, `snippet_end` and any omitted sections before citing a line. A hit with only a signature establishes location. Read the body to establish behavior. When the host spills a large result to an output file, inspect that result or narrow the request.

`omitted_ranges` contains inclusive line pairs within the enclosing symbol that this particular excerpt leaves out. Another result may already cover them. Merge ranges only within the same file and revision. Working-tree definitions may be single-line previews. An absent gap list alone never certifies completeness. For a local file use the host's line reader with offset and limit, and check the returned boundaries.
