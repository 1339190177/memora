# Verify behavior across branches

Choose the smallest representation that resolves the question. Use it to check the answer. Show it only if it helps the reader.

- **Precedence or fallback.** Trace each supplied input to its first decisive return, including normalization and any second lookup. For competing inputs, compare both present, first absent, and first present but false-like where distinguished by code. Record input, guard, result and source. Check whether the exact comparison is truthiness, identity, presence or an explicit sentinel.
- **Gates and permissions.** For each proposed prerequisite, trace the operation with that condition absent. Distinguish what exposes a choice, what enables it, and what permits execution. A successful example using several options does not show that every option is required.
- **Lifecycle and callbacks.** Follow registration, invocation and cleanup separately. Record who owns the state, when it is copied or shared, which loop exits early and which later phases still execute. For nested calls, track each invocation's view of mutable state.
- **Concurrency and failures.** Identify the event ordering guaranteed by synchronization. Trace possible orderings at each wait or wakeup. Account for every state update, rollback, notification and returned value, including observers still waiting. Avoid assuming scheduler order.

## Check the disputed case

Write down the smallest pair of executions that should differ. Hold all other inputs constant. For a compound guard, find an example where only the disputed condition blocks progress. For a threshold, calculate the initial value, delta and resulting value separately. For callbacks distinguish capturing a reference from invoking it.

Read the fixture, any helper it delegates to, and the actual assertion together. Trace one parameter row at a time. Inputs from separate rows do not coexist. Check the observation point relative to each state change.

| Observation | Supported claim |
| --- | --- |
| The changed guard would produce a different asserted value or error | The assertion distinguishes these outcomes |
| A loop or barrier depends on the guard to terminate | The test relies on that behavior for progress. Identify the synchronization and any remaining race |
| The path ran but a different value was checked | The path is exercised. State which observation is missing |

Example: a cache test primes one entry and checks only the returned payload. A second fetch could produce the same payload. To establish reuse, look for a fetch count or a failing fallback. Search for public effects and spies before reporting a coverage gap.

Before finishing, replay the user's concrete cases against the conclusion. Remove any universal claim contradicted by a branch. If the evidence supports different outcomes, state the condition for each instead of choosing one.
