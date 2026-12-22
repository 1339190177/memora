# Query patterns

Build a query from one stable anchor and one discriminating term. These are retrieval phrases, with no special wildcard or Boolean syntax implied. The identifiers below are illustrative. Replace them with the project's terminology.

| What you know | First probe | Pivot when weak |
| --- | --- | --- |
| Symptom in another language, e.g. “续租后仍过期” | `code.context {"query":"lease renewal expiration"}` | Reuse the actual field or status returned, then trace its writer and reader separately. |
| Exact error with interpolated data | `code.search {"query":"invalid lease duration","limit":4}` | Drop IDs and formatted values. For exact punctuation use a local fixed-string search. |
| Public API or config name | `code.search {"query":"lease_timeout"}` | Look for the parser, internal name, default and consuming branch. Split snake_case or camelCase if needed. |
| Hook, interface or event | `code.context {"query":"register observer"}` | Query the emitted event or the bound implementation separately. An interface hit may be only a declaration. |
| Failing assertion | `code.def {"symbol":"test_lease_expiry"}` | Read fixture setup and the production call under test. Search for the behavior if the test is a string-named case. |
| Same term dominates unrelated modules | `code.search {"query":"lease renew","limit":5}` | Keep the domain noun, replace the generic verb with a distinctive type, then use file-scoped `code.def`. |

For “why does X happen before Y?”, look up each transition independently and join them at the caller. For questions about absence, look for both registration and cancellation or removal. Avoid pasting an entire issue into one query. If two approaches yield the same weak matches, switch to local source search, e.g. `rg -n -F -- 'lease expired' src` or a scoped regex such as `rg -n 'renew(al)?|expires_at' src` when available. Check [index diagnostics](troubleshooting.md) if known symbols are missing.
