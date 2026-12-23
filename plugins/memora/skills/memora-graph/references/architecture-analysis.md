# Map a subsystem

Choose breadth for a map and depth for a single execution path. Keep the scope tied to the requested capability. A single investigation can start broad and then follow one representative path.

- A behavior query can locate a public entry point. Cross-check the entry against a package export, route registration, command dispatcher or application wiring. If the name spans several layers, use `--modules` with the repository's vocabulary. Module summaries suggest where to read.
- Identify the part that owns the state and the boundary that performs the observable effect. Use definitions and callers to verify ownership where it is uncertain. Use `memora code symbols --file PATH` for a local inventory when a file hosts several competing implementations.
- Connect the boundaries using [code navigation](code-navigation.md). Distinguish imports from invocation, registration from execution, and in-memory changes from durable writes. Check actual dependency selection in factories, adapters and feature flags. For asynchronous work, find both producer and consumer and the identifier that joins them.
- A test at the relevant boundary can confirm the path. A unit test of an adapter alone cannot establish which adapter is active.

For ownership claims, follow creation, handoff, reuse and release. Check each early return against the cleanup path. Distinguish a test that invokes the public entry point from one that constructs a component directly. A successful response can demonstrate routing while leaving cleanup unobserved.

For reused state, mark the last action of this invocation and the first action of the next one. Check which object owns each operation before inferring order from a lifecycle comment.

Report the component responsibilities and a short path from input to effect. Include a diagram only when useful. Mark unverified joins, optional components and environment-dependent paths. Stop expanding once the question's boundaries are explained. Avoid exporting a whole graph for a local question.
