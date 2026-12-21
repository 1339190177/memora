# Recover a useful read

| Symptom | Check and next action |
| --- | --- |
| Tool name or arguments rejected | Check the live schema or [tool contracts](tool-contracts.md). Retry once with just `query` for context/search or `symbol` for def. Keep optional fields out until needed. |
| No MCP server, wrong checkout or inaccessible Skill file | Check the host's working directory. From the intended Git root try `memora --project . code "terms" --lexical --limit 5`. If the CLI is missing or blocked, use local source. Do not change host permissions. |
| Empty, stale or `literal_only` matches | Run `memora code health` in the project. Compare indexed, stale, unindexed and parse-failed counts. Verify a known identifier against a tracked source file. When writes to the local index are allowed, run `memora code-index` and retry the original query once. In read-only work, inspect source directly. |
| File exists but graph edges are missing | Check `memora code capabilities` for language and relation support. A healthy index can still have unresolved calls. Follow references through imports and registration in source. |
| Snippet ends early, repeated results or output diverted to disk | Check actual returned lines. Read the missing local interval or narrow to a symbol and file. For repeated weak matches use [query patterns](query-patterns.md). |
| Historical lookup fails | Verify that the commit and historical path exist locally. A shallow checkout may lack the base. If unavailable, report which side could be verified. |

Avoid repeating unchanged failures. When falling back, tell the reader what the missing evidence prevents you from concluding.
