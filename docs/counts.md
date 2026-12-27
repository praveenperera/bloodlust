# What can one call cost?

The checker reports two upper bounds on heap requests in the checked build. A finite bound applies to every input under the [rules and trust assumptions](rules-and-limits.md#trust-assumptions). It can be higher than any measured count.

- **On return** counts work up to a normal return. A caller can rely on a callee's runtime limit for the part of the call inside its guard. If the callee exceeds the limit, its guard panics. The callee's own report shows what its body could do before this check.
- **All prefixes** includes work before a panic, during cleanup and in calls that never finish. A guard that checks only on return cannot reduce this number.

A parameter's destructor runs outside the guard. It counts on both paths where it can run. The checker uses a guard only when it sees the runtime entry with a constant limit and can isolate the guarded region. A direct request to `System` bypasses the global meter, so it prevents this reduction. The meter itself, panic machinery and panic hooks are outside these counts.

The checker adds sequential requests and takes the largest alternative at a branch. Each possible growth counts even when the capacity is sufficient. For example, reserving 128 bytes for a string and appending two short strings normally costs one request. The upper bound is three. The checker makes no claim about the number of bytes.

A loop or recursive call that can repeat a request gives no numeric bound, even with a fixed trip count. The report shows the cycle. Missing code and arithmetic overflow also give no number. A positive runtime limit still applies in each case. A bound above it is a note. The static zero-allocation rule still rejects any possible request.
