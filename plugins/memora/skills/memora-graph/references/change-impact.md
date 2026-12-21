# Assess a proposed change

Pin the target symbol to a file and name the contract being changed. Different questions need different dependents. A return-type change can affect type consumers while an error-path change can affect callers that catch it. For actual commits use [revision analysis](revision-analysis.md).

- Start with `memora code impact NAME --file PATH --depth 2`. Verify `definitions` and `view`. Examine direct callers and associated tests before widening scope. Look at importers, field readers or writers, implementors and routes only if relevant. Check `confidence`, `provenance` and `dependents_evidence` alongside counts. Historical co-change suggests files to inspect, without establishing a dependency.
- Confirm a direct edge with `memora code neighbors NAME --file PATH --relation CALLS --direction in` and the call site. Follow the strongest affected caller up one more level if the changed value, error or side effect propagates. A wrapper that translates or absorbs the change can end the path. Deduplicate repeated sites when reporting unique callers.
- Inspect `memora code neighbors NAME --file PATH --relation TESTS --direction in` and check what the assertions exercise. Include indirect tests of the public behavior if the graph misses them. For a missing test, describe the smallest input and assertion that would distinguish the change.

Replay a candidate test twice with the same inputs, changing just the proposed contract. Identify the first observation that must differ. Check that the assertion happens after the change and that the fixture creates distinguishable alternatives. Separate guaranteed failures from outcomes that require an additional implementation choice. Trace notification, cleanup and returned results independently.

Report confirmed consumers, plausible indirect effects and verification gaps separately. Tie any priority recommendation to reachable behavior and test coverage. Preserve computed risk labels as tool output and explain any independent assessment.
