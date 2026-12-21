# Navigate a call chain

From the target Git root, replace NAME and PATH with an actual identifier and repository-relative file. Start from a definition or a confirmed call site. For overloaded names, check imports and enclosing types before following a match.

| Question | Focused CLI read |
| --- | --- |
| What does the function connect to? | `memora code explain NAME --file PATH` |
| Which functions call it? | `memora code neighbors NAME --file PATH --relation CALLS --direction in` |
| Which functions does it call? | `memora code neighbors NAME --file PATH --relation CALLS --direction out` |
| Which tests have direct edges? | `memora code neighbors NAME --file PATH --relation TESTS --direction in` |

Extend with `--depth 2` on neighbors only if one hop cannot connect the endpoints. Inspect one representative call expression per critical hop. A matching name alone can point to the wrong receiver. Confirm argument transformation, the selected overload and the returned value.

For indirect dispatch, find where the function is passed or registered and where the stored reference is invoked. For dependency injection, verify the binding in the active configuration. If no static edge connects them, cite the two locations and label the inference. Test edges may miss parameterized tests or indirect calls. Search assertions using observable output or the public API and verify the fixture invokes this path.
