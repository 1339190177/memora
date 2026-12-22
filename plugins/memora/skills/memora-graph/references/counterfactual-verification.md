# Check whether a test would fail

Use this when someone asks what would break, which test catches it, or whether two behaviors really differ. Choose a concrete witness before listing affected tests.

## Work backward from an observation

1. Open the assertion, including any helper or parameter table. Write down the exact expected value, error, call count or termination condition. Locate when the actual value was captured. A later check can compare a snapshot made much earlier. For a reference, check whether later writes are visible.
2. Reconstruct one fixture from its entry point. Include defaults, implicit inputs added by wrappers, repeated operations and any state retained across calls. Follow the identity of the object being inspected. Keep rows, requests and invocations separate.
3. Replay the same fixture with only the requested change. Find the earliest changed decision, then propagate its effect until it reaches the observation or is overwritten, normalized, ignored or bypassed. If different decisions converge on the same result, this assertion cannot distinguish them.

For difficult cases keep a short working table. Show the decisive row when useful.

| Fixture and observation line | Value before | Value after | First differing guard or reason they coincide |
| --- | --- | --- | --- |
| Example, a loader returns a cached object or a new equal object | equal content | equal content | A content comparison passes both ways |
| Same fixture, factory calls after two loads | 1 | 2 | The extra call is observable only if counted |

## Match a concrete assertion

Substitute the actual fixture inputs into both operands. Preserve the type, exact string or sequence, and the point in time at which each operand is evaluated. For parameterized tests, check each relevant row separately. A pattern used to select a case may look similar to the concrete value asserted.

Trace observable channels separately. A return value may change while side effects continue. List any additional decision needed to change an event, cleanup time or counter. A changed branch with an unchanged assertion is a useful negative example.

## Challenge a negative conclusion

Search for the observable result, public entry points, adapters and fixtures that could exercise the changed branch indirectly. Expand parameterized cases and generated inputs. Check whether two distinct values can reach the same decision through composition even when a single input forbids it. A test name need not mention the branch.

For concurrency, separate a required happens-before relation from one possible schedule. Count resources held, requested and actually granted at each synchronization point. Distinguish an explicit assertion from a loop that would stop making progress.

When the proposal leaves details open, change only the named behavior. Treat other effects as conditional on extra choices. Report a guaranteed failure only with a concrete unequal result or a proven loss of progress. If you cannot trace one, name the nearest checked assertion and the remaining gap. Avoid universal claims from a search miss.

If permitted to execute a safe reproduction, use an isolated copy, run the focused test unchanged, change only the disputed decision and rerun the same test. Compare the failure line and actual value. In read-only work label the result as a prediction.
