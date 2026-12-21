# Map a subsystem

Choose breadth for a map and depth for a single execution path. Keep the scope tied to the requested capability. A single investigation can start broad and then follow one representative path.

1. Locate a public entry point with a behavior query. Cross-check the entry against a package export, route registration, command dispatcher or application wiring. If the name spans several layers, sample a few modules with `memora code "domain terms" --modules --limit 5`. Module summaries suggest where to read.
2. Identify the part that owns the state and the boundary that performs the observable effect. For each, find one definition and one caller. Use `memora code symbols --file PATH` for a local inventory when a file hosts several competing implementations.
3. Connect the boundaries using [code navigation](code-navigation.md). Distinguish imports from invocation, registration from execution, and in-memory changes from durable writes. Check actual dependency selection in factories, adapters and feature flags. For asynchronous work, find both producer and consumer and the identifier that joins them.
4. Verify a representative path with a test at the same boundary. A unit test of an adapter alone cannot establish which adapter is active.

For ownership claims, follow creation, handoff, reuse and release. Check each early return against the cleanup path. Distinguish a test that invokes the public entry point from one that constructs a component directly. A successful response can demonstrate routing while leaving cleanup unobserved.

For reused state, mark the last action of this invocation and the first action of the next one. Check which object owns each operation before inferring order from a lifecycle comment.

Report the component responsibilities and a short path from input to effect. Include a diagram only when useful. Mark unverified joins, optional components and environment-dependent paths. Stop expanding once the question's boundaries are explained. Avoid exporting a whole graph for a local question.
