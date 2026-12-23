# Adapting a query to the repository

Keep exact identifiers, paths and error fragments supplied by the user. For a behavior described in natural language, use vocabulary from the repository when available. Preserve the distinction between the user's observation and any proposed mechanism.

If results are ambiguous, narrow by the enclosing type, module or call site. A declaration can help locate a symbol even when the behavior lives in an implementation or callback. With generated text, stable literal fragments may be more useful than formatted values. Use local fixed-string search when punctuation matters.

When a relationship is unclear, search for each endpoint and verify the connection at the call or data transfer. If searches keep returning the same unrelated results, inspect local sources or check [index diagnostics](troubleshooting.md).
