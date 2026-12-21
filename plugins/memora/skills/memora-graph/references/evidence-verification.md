# Verify behavior across branches

Choose the smallest representation that resolves the question. Use it to check the answer. Show it only if it helps the reader.

- **Precedence or fallback.** Trace each supplied input to its first decisive return, including normalization and any second lookup. For competing inputs, compare both present, first absent, and first present but false-like where distinguished by code. Record input, guard, result and source. Check whether the exact comparison is truthiness, identity, presence or an explicit sentinel.
- **Gates and permissions.** For each proposed prerequisite, trace the operation with that condition absent. Distinguish what exposes a choice, what enables it, and what permits execution. A successful example using several options does not show that every option is required.
- **Lifecycle and callbacks.** Follow registration, invocation and cleanup separately. Record who owns the state, when it is copied or shared, which loop exits early and which later phases still execute. For nested calls, track each invocation's view of mutable state.
- **Concurrency and failures.** Identify the event ordering guaranteed by synchronization. Trace possible orderings at each wait or wakeup. Account for every state update, rollback, notification and returned value, including observers still waiting. Avoid assuming scheduler order.
- **Tests.** Read setup and assertions. A nearby test may exercise only part of a proposed scenario. Mark extra consequences as deductions and name the missing assertion. If runtime verification is requested and permitted, isolate the smallest experiment that separates the alternatives.

Before finishing, replay the user's concrete cases against the conclusion. Remove any universal claim contradicted by a branch. If the evidence supports different outcomes, state the condition for each instead of choosing one.
