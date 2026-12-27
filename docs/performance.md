# Performance

The original studies compare Bloodlust with plain Rust. The follow-up tests compare two versions of Bloodlust. All runs used the same machine on December 26 or 27, 2026.

- **A call to an empty function takes about 11 ns with a guard and 17 ns with two,** and less than 1 ns without one. On a function that takes 2 µs, that is too small to separate from noise. A copy of a few hundred bytes took 32 ns with a guard and 17 ns without. In 0.3.0, an empty guard took 14 ns, two took 28 ns and the guarded copy took 38 ns ([paired guard tests](#guards-and-checks)).
- **A guard can also move the code behind it.** In the ordinary release build, a hot loop in the same function as its guard ran 48% slower in two of three guarded programs. The loop had landed on a slow address. The same loop is just as slow there without a guard.
- **The `Counting` wrapper costs too little to measure when nothing is counted.** With one or four threads, the difference from plain copies was within noise, and the intervals allow at most 0.9 ns per allocation. In 0.3.0 it cost about 3 ns with four threads ([copy test](#allocation-accounting-after-030)).
- **`effects()` alone costs nothing at run time.** It adds no guard.
- **The scoped protocol of `linear::run` adds no cost.**
- **One tick per byte added 0.132 ns per byte in the ordinary release build** of the [word scan](#work-budgets). A single tick per word was too small to separate from noise.
- **Lists in `Scratch` cost about as much as new lists on the heap.** This holds for the ordinary methods in a real program. `try_push` and `try_extend` take about 5% longer there, and 1.5 to 2.2 times as long when a program only fills one list. [Lists in fixed storage](#lists-in-fixed-storage) has the details.
- **Vectors that are cleared and used again are faster than `Scratch`** in every comparison.
- **A clean build took about 5 CPU seconds longer in dev and 7 in release** in the original study, mostly for the dependencies of the macro. [Fewer parser features](#macro-dependencies-after-030) have since cut about 0.9 seconds from a clean release build. After an edit, the difference is 0.01 to 0.04 CPU seconds.
- **A `cargo bloodlust check` from scratch costs about as much as a clean build with the same compiler.** The difference was too small to measure with five pairs. The intervals still allow up to about a fifth more CPU time. Since 0.1.2, later checks [reuse dependencies](cli.md#dependency-cache), which these measurements do not cover.

## Method

The contract comparisons use two programs from the same source and release profile, with the same `mimalloc`. They differ only in their contracts and in the `Counting` wrapper. [Work budgets](#work-budgets) and [fixed storage](#lists-in-fixed-storage) have separate workloads.

| Program | Wrapper | Contract |
|---|---|---|
| Plain | No | None |
| `effects()` only | No | `effects()` |
| Idle wrapper | Yes | None |
| `no_alloc` | Yes | `effects(), no_alloc` |
| `budget(...)` | Yes | A positive limit for each call |
| Nested guards | Yes | A guarded function that calls another one |

| Workload | One operation |
|---|---|
| Frame | One of 4,096 frames of 64×64 RGBA pixels, integer math only |
| Copy | One new allocation of 16 to 1,024 bytes and a copy into it. 4,096 copies are 2,161,092 bytes |
| Export | 16 records written to memory with a length prefix, then finished. Every eighth export is aborted halfway |
| Empty | A call that does nothing. Shows only the guard, not a realistic overhead |

**Checks.** Each process checks its results outside of the timed part. It compares all frames, copies and exports with an independent reference. It then changes one pixel or byte and requires that the comparison fails. Programs with a wrapper also prove that the wrapper and the guards are active. Copy counts must match exactly, and a limit that is one lower must be exceeded.

**Samples in the original study.** One process gives one value, because repeated calls in one process are not independent. A runtime comparison has 10 pairs of processes and a build comparison has 5. The order alternates within the pairs. Both runs of a runtime pair use the same CPU cores.

**Main number in the original study.** The machine was busy with other work. A program on the other hardware thread of a core slows this one by about half, and it can only add time. Runtime tables therefore show the thread CPU time per operation in the fastest of 192 chunks of about 1 ms (96 for the empty call). Throughput counts all completed operations and includes the disturbance.

**Reading the original tables.** Values are medians with the full range. Overhead is the median of the paired differences, so it can differ from the difference of the two medians. Intervals are 95% bootstrap intervals over whole pairs. Plain against itself shows the noise. An overhead inside that range is not a finding.

## Allocation accounting after 0.3.0

The allocator can now test one byte to skip accounting on an idle thread.
A scope and the thread use the same snapshot format. It stores the nesting
depth with either the totals or the first reason they were lost. These
measurements compare the changes with `9d386af` on December 27. The
[original runtime study](#runtime) below compares contracts with plain code.

The copy input and checks are the same as in the original study. Each open
measurement covers 4,096 requests of 128 through 191 bytes, repeated in
order. Ordinary allocations reserve a byte vector. Zeroed allocations
create a vector of zeros. Growth reserves 64 bytes first and then grows to
the requested size. **Growth includes both requests.** Each pass checks
4,096 requests and 653,312 bytes, or 8,192 and 915,456 for growth. A
separate run checks that a limit one request lower fails.

One and four workers ran ten alternating pairs on the same cores, with
the default release profile and stable Rust 1.101.0. The one-minute load
average ranged from 20.8 to 22.7. Values are median thread CPU nanoseconds
per operation, taking the mean of each worker's best of 96 chunks. Brackets
give 95% bootstrap intervals for the median paired difference. A negative
change means less time. Callgrind counts are per operation on one thread,
subtracting a one-pass run from five passes to exclude setup and checks.

| Work | Threads | Before, ns | After, ns | Change, ns [95% CI] | Instructions before → after |
|---|---:|---:|---:|---:|---:|
| Idle copy against itself | 1 | 20.43 | 20.36 | −0.31 [−2.73, +1.17] | 249 → 249 |
| Idle copy | 1 | 20.46 | 17.17 | −2.90 [−4.96, +0.36] | 249 → 221 |
| Allocation | 1 | 12.09 | 9.58 | −2.57 [−3.31, −2.42] | 151 → 127 |
| Zeroed | 1 | 15.17 | 11.11 | −4.23 [−5.18, −3.87] | 187 → 162 |
| Growth | 1 | 30.24 | 25.51 | −5.11 [−6.61, −4.72] | 407 → 356 |
| Idle copy against itself | 4 | 20.84 | 21.05 | +0.19 [−0.12, +0.90] | |
| Idle copy | 4 | 21.56 | 17.85 | −3.61 [−4.57, −2.75] | |
| Allocation | 4 | 12.16 | 9.11 | −2.92 [−3.30, −2.56] | |
| Zeroed | 4 | 15.54 | 11.12 | −4.20 [−4.42, −3.55] | |
| Growth | 4 | 29.99 | 24.87 | −5.20 [−6.02, −4.23] | |

The first single-thread idle interval includes zero. In a separate 24-pair
confirmation at load 11 to 14, idle copies fell from 12.74 to 11.21 ns.
The paired change was −1.55 ns [−1.70, −1.41]. The original against
itself changed by +0.03 ns [−0.07, +0.13]. Compared with plain copies,
the remaining idle cost was too small to resolve on either one thread
(−0.19 ns [−1.45, +0.88]) or four (−0.20 ns [−0.69, +0.19]).

### Guards and checks

The guard still closes the scope on every return and unwind. Only a failure
needs to check whether reporting it would cause a second panic. With the
new snapshot and this change together, the same runs as above gave the
following results. A budget on an empty call allowed four requests and
4,096 bytes. A budget on a copy allowed one request and 1,024 bytes.

| Work | Threads | Before, ns | After, ns | Change, ns [95% CI] | Instructions before → after |
|---|---:|---:|---:|---:|---:|
| Empty guard against itself | 1 | 14.30 | 14.38 | −0.06 [−0.33, +0.19] | 184 → 184 |
| Empty `no_alloc` | 1 | 14.25 | 11.30 | −3.20 [−5.20, −2.51] | 184 → 155 |
| Empty `budget` | 1 | 14.18 | 11.68 | −3.23 [−4.59, −2.10] | 183 → 154 |
| Two empty guards | 1 | 28.19 | 17.40 | −10.89 [−11.76, −8.88] | 370 → 303 |
| Empty `check` | 1 | 17.03 | 11.71 | −5.39 [−6.02, −4.53] | 164 → 138 |
| Guarded copy | 1 | 38.12 | 32.28 | −7.21 [−7.89, −5.89] | 444 → 387 |
| Nested copy | 1 | 39.97 | 32.20 | −8.35 [−9.11, −7.78] | 466 → 396 |
| Guarded copy | 4 | 39.39 | 32.80 | −7.47 [−9.27, −5.07] | |
| Nested copy | 4 | 40.36 | 32.43 | −8.22 [−10.86, −6.02] | |

Deferring the panic check alone saved 1.57 ns [0.62, 2.32] on the empty
guard. Its effect alone on guarded copies was unclear (−0.26 ns [−1.60,
+0.22]). Inlining guard entry and exit instead made the empty function
510 bytes, up from 68. It added 8.75 ns [7.39, 9.95] to two guards.
The shared guard leaves the empty function at 70 bytes.

### Frame placement

The compiler still inlined the inner guarded function in the nested frame.
Both the plain and guarded pixel loops were scalar. The guarded loop kept
one extra register copy per pixel. The function with the loop took 102 bytes
plain and 167 with `no_alloc` (169 before). Moving the loop behind a call
gave a 109-byte guarded function plus a shared 102-byte loop function.

To test the effect of placement, the linker shuffled sections with seeds 1
through 40. Both loops appeared at all four 16-byte offsets in a cache line.
Each pair used the same seed and core, and each process checked all 4,096
frames before timing 48 chunks of 512 frames. The load average was 26 to 31.
This table uses **means** over placements and paired 95% t intervals, so
both slow and fast placements contribute to the estimate.

| One frame | Before, ns | After, ns | Change, ns [95% CI] |
|---|---:|---:|---:|
| Original inline loop against itself | 2,939 | 2,934 | −6 [−100, +89] |
| Inline loop, original to new guard | 2,950 | 2,947 | −3 [−255, +249] |
| Separate loop, original to new guard | 2,792 | 2,767 | −26 [−242, +191] |
| New guard, inline to separate loop | 2,856 | 2,821 | −35 [−256, +185] |

No form reliably avoided the [slow placements](#frame-with-the-loop-in-the-guarded-function).
Measure the actual program before moving its loop.

### First use

Twelve alternating pairs showed no clear change. Each preparation sample
is the median on 101 fresh threads. The thread CPU run had load 11 to 14.
Its 10 ns saving was within the self comparison. Startup uses the process
CPU time of 100 launches through `taskset`, divided by 100.

| Work | Before | After | Change [95% CI] |
|---|---:|---:|---:|
| Preparation against itself, CPU ns | 622 | 621 | −0.5 [−15, +10] |
| First `prepare_thread`, CPU ns | 621 | 611 | −10 [−15, −9.5] |
| Preparation against itself, elapsed ns | 757 | 757 | −5 [−20, +6] |
| First `prepare_thread`, elapsed ns | 757 | 772 | +11 [−10, +20] |
| Startup against itself, µs | 980 | 1,000 | +15 [−210, +65] |
| Start, prepare and exit, µs | 1,020 | 985 | −20 [−95, +720] |

## Runtime

These are the original comparisons with plain Rust, before the [accounting changes](#allocation-accounting-after-030).

### Frame

The pixel loop is a function of its own here, so every program runs the same machine code for it and only the guard differs.

One thread:

| Program | Plain, ns | Candidate, ns | Overhead [95% CI] | Added ns [95% CI] |
|---|---|---|---|---|
| Plain against itself | 2,726 (2,119 to 3,115) | 2,848 (2,118 to 3,512) | +3.7% [-2.1, +31.2] | +105 [-60, +707] |
| `effects()` only | 2,185 (2,081 to 2,703) | 2,158 (2,100 to 2,803) | -0.7% [-3.0, +1.6] | -14 [-67, +33] |
| Idle wrapper | 2,169 (2,041 to 2,963) | 2,179 (2,042 to 2,770) | +0.0% [-4.4, +0.7] | +1 [-130, +15] |
| `no_alloc` | 2,067 (2,052 to 2,986) | 2,090 (2,047 to 2,164) | +0.1% [-2.5, +1.7] | +2 [-54, +34] |
| `budget(...)` | 2,140 (2,059 to 2,923) | 2,126 (2,101 to 2,175) | +0.3% [-0.9, +1.4] | +5 [-20, +31] |
| Nested guards | 2,198 (2,078 to 3,155) | 2,289 (2,120 to 3,006) | +2.0% [+1.1, +2.7] | +43 [+24, +65] |

Four threads:

| Program | Plain, ns | Candidate, ns | Overhead [95% CI] | Added ns [95% CI] | Throughput [95% CI] |
|---|---|---|---|---|---|
| Plain against itself | 2,186 (2,109 to 2,475) | 2,183 (2,094 to 2,634) | +0.3% [-1.0, +9.8] | +7 [-22, +236] | -4.1% [-18.5, +4.1] |
| `effects()` only | 2,172 (2,108 to 2,690) | 2,191 (2,117 to 2,669) | -0.3% [-1.0, +1.2] | -6 [-23, +25] | -0.5% [-16.2, +8.3] |
| Idle wrapper | 2,175 (2,106 to 2,544) | 2,195 (2,103 to 2,413) | -0.1% [-0.8, +4.5] | -2 [-17, +97] | +7.5% [-8.3, +19.6] |
| `no_alloc` | 2,157 (2,087 to 2,343) | 2,143 (2,098 to 2,305) | -0.6% [-4.8, +1.0] | -14 [-110, +21] | +2.1% [-4.9, +19.9] |
| `budget(...)` | 2,154 (2,108 to 2,361) | 2,164 (2,107 to 2,630) | -0.1% [-1.2, +4.7] | -2 [-26, +103] | +1.2% [-8.2, +9.2] |
| Nested guards | 2,152 (2,094 to 2,464) | 2,168 (2,116 to 2,476) | +1.0% [-0.2, +1.7] | +21 [-4, +35] | +5.3% [-1.2, +21.2] |

No median exceeds 5%, and the idle wrapper stays below 2%, although some intervals are wider than that. The empty call below gives a better estimate of the guard itself. Its 12 ns are 0.6% of a frame.

The plain comparison with itself has a wide interval with one thread. Some of its processes never had their core to themselves.

### Frame with the loop in the guarded function

This is the more usual way to write it. The compiler sees the guard and the loop together. The ordinary release build gives:

| Program | Plain, ns | Candidate, ns | Overhead [95% CI] | Added ns [95% CI] |
|---|---|---|---|---|
| Plain against itself | 2,107 (2,034 to 2,114) | 2,105 (2,054 to 2,781) | -0.1% [-0.3, +0.4] | -1 [-6, +7] |
| `effects()` only | 2,104 (2,050 to 2,140) | 2,103 (2,048 to 3,125) | -0.2% [-0.8, +0.4] | -5 [-18, +8] |
| Idle wrapper | 2,143 (2,047 to 2,837) | 2,127 (2,031 to 3,108) | -0.2% [-1.2, +0.5] | -5 [-26, +11] |
| `no_alloc` | 2,162 (2,058 to 2,206) | 3,173 (3,055 to 3,290) | +48.1% [+46.4, +48.7] | +1018 [+998, +1043] |
| `budget(...)` | 2,170 (2,042 to 2,205) | 3,190 (3,047 to 3,329) | +47.5% [+45.5, +48.4] | +1004 [+994, +1042] |
| Nested guards | 2,138 (2,062 to 3,080) | 2,188 (2,059 to 3,706) | +1.3% [-2.9, +20.7] | +27 [-76, +431] |

`no_alloc` and `budget(...)` exceed 5% by far, and the result repeats. The guard does not cause it by running longer. It adds 12 ns, not 1,000 ns. The cause is where the loop starts within a 64-byte cache line.

| Start of the loop | Loop of the plain program | Loop with one more register copy |
|---|---|---|
| 0 | Slow | Slow |
| 16 | Fast | Slow |
| 32 | Fast | Fast |
| 48 | Fast | Fast |

Slow is about 3,200 ns per frame and fast is about 2,200 ns. This table comes from a separate test that ran both loops from the compiled programs at each address, without any guard. The test is not part of `measure/`. The compiler emits the extra register copy in the programs with one guard.

The addresses in the measured programs predict every result:

| Program | Ordinary build | Functions aligned to 64 bytes |
|---|---|---|
| Plain | 16, fast | 32, fast |
| `effects()` only | 48, fast | 32, fast |
| Idle wrapper | 16, fast | 32, fast |
| `no_alloc` | 16 with the extra copy, slow | 16 with the extra copy, slow |
| `budget(...)` | 16 with the extra copy, slow | 48 with the extra copy, fast |
| Nested guards | 48, fast | 0, slow |

With functions aligned, a different set of programs is slow:

| Program | Plain, ns | Candidate, ns | Overhead [95% CI] | Added ns [95% CI] |
|---|---|---|---|---|
| Plain against itself | 2,578 (2,082 to 3,246) | 2,223 (2,123 to 3,044) | +0.1% [-15.2, +1.8] | +2 [-464, +40] |
| `effects()` only | 2,092 (2,049 to 2,953) | 2,098 (2,074 to 2,186) | +0.4% [-0.1, +1.3] | +9 [-1, +27] |
| Idle wrapper | 2,105 (2,045 to 2,179) | 2,103 (2,044 to 2,195) | +0.0% [-0.8, +0.9] | +0 [-17, +19] |
| `no_alloc` | 2,129 (2,056 to 2,165) | 3,158 (3,047 to 3,186) | +48.1% [+48.0, +48.5] | +1022 [+1006, +1032] |
| `budget(...)` | 2,114 (2,043 to 2,140) | 2,153 (2,085 to 2,176) | +2.0% [+1.7, +2.2] | +41 [+36, +48] |
| Nested guards | 2,116 (2,048 to 2,164) | 3,173 (3,067 to 3,228) | +49.4% [+49.1, +49.8] | +1048 [+1033, +1057] |

When every loop starts at offset 0, all programs are about equally slow and the overhead falls below 1%:

| Program | Plain, ns | Candidate, ns | Overhead [95% CI] | Added ns [95% CI] |
|---|---|---|---|---|
| Plain against itself | 3,168 (3,032 to 3,231) | 3,180 (3,032 to 3,476) | +0.3% [-0.0, +1.4] | +10 [-1, +44] |
| `effects()` only | 3,185 (3,053 to 3,388) | 3,156 (3,047 to 3,225) | -0.6% [-1.9, -0.1] | -18 [-60, -2] |
| Idle wrapper | 3,159 (3,035 to 3,183) | 3,144 (3,043 to 3,228) | -0.2% [-0.5, +0.2] | -6 [-15, +6] |
| `no_alloc` | 3,046 (3,030 to 3,149) | 3,058 (3,034 to 3,175) | +0.4% [+0.0, +0.5] | +11 [+0, +16] |
| `budget(...)` | 3,055 (3,005 to 3,165) | 3,067 (3,053 to 3,170) | +0.3% [-0.1, +0.7] | +10 [-3, +20] |
| Nested guards | 3,073 (3,039 to 3,175) | 3,097 (3,058 to 3,199) | +0.7% [+0.4, +1.0] | +22 [+11, +30] |

Any change in front of a hot loop can have this effect, in both directions. Which part of the processor causes it is not known, because hardware counters were not available.

If a guarded function has a hot loop, measure it in your own program. Moving the loop into a separate function with `#[inline(never)]` keeps the guard from changing its code, as in the first frame tables. That function still has an address of its own, which can be a slow one.

### Copy

One thread:

| Program | Plain, ns | Candidate, ns | Overhead [95% CI] | Added ns [95% CI] |
|---|---|---|---|---|
| Plain against itself | 16.53 (11.45 to 17.08) | 13.81 (11.34 to 17.02) | -0.5% [-4.3, +1.7] | -0.07 [-0.70, +0.24] |
| Idle wrapper | 11.69 (10.90 to 12.10) | 13.36 (12.97 to 17.91) | +14.4% [+13.1, +17.6] | +1.69 [+1.55, +1.95] |
| `budget(...)` | 11.68 (10.99 to 17.12) | 30.05 (28.11 to 39.06) | +150.9% [+118.4, +163.5] | +18.27 [+17.07, +20.51] |
| Nested guards | 11.51 (11.24 to 15.52) | 30.28 (29.22 to 37.22) | +162.2% [+159.9, +166.5] | +18.86 [+18.32, +19.59] |

Four threads:

| Program | Plain, ns | Candidate, ns | Overhead [95% CI] | Added ns [95% CI] | Throughput [95% CI] |
|---|---|---|---|---|---|
| Plain against itself | 13.65 (11.60 to 16.21) | 13.37 (11.52 to 15.22) | -1.0% [-6.1, +3.2] | -0.14 [-0.89, +0.38] | +6.9% [-11.5, +15.2] |
| Idle wrapper | 13.59 (12.16 to 14.84) | 16.30 (15.02 to 19.43) | +24.9% [+9.5, +33.4] | +3.24 [+1.41, +4.34] | -20.5% [-24.5, -12.5] |
| `budget(...)` | 12.72 (11.40 to 15.45) | 30.76 (29.51 to 31.65) | +145.8% [+122.4, +155.5] | +18.09 [+16.25, +18.90] | -51.2% [-56.0, -46.7] |
| Nested guards | 12.94 (11.35 to 14.69) | 31.88 (30.74 to 37.57) | +149.6% [+131.4, +173.0] | +19.13 [+18.02, +20.65] | -59.6% [-63.5, -51.8] |

The idle wrapper exceeds 2% here. It adds under 2 ns to a copy of about 12 ns with one thread, and about 3 ns with four. Each guarded copy pays for a guard and for counting one request.

### Export

One thread:

| Program | Plain, ns | Candidate, ns | Overhead [95% CI] | Added ns [95% CI] |
|---|---|---|---|---|
| Direct against itself | 29.88 (28.20 to 30.74) | 29.66 (28.01 to 30.23) | -0.4% [-1.7, -0.1] | -0.12 [-0.49, -0.02] |
| Scoped | 29.78 (28.63 to 49.22) | 24.17 (23.10 to 28.35) | -19.0% [-20.2, -18.1] | -5.60 [-6.06, -5.33] |

Four threads:

| Program | Plain, ns | Candidate, ns | Overhead [95% CI] | Added ns [95% CI] | Throughput [95% CI] |
|---|---|---|---|---|---|
| Direct against itself | 29.81 (29.12 to 34.74) | 29.67 (28.55 to 34.98) | -0.5% [-2.3, +1.1] | -0.16 [-0.69, +0.37] | -1.6% [-20.1, +16.5] |
| Scoped | 30.41 (29.13 to 35.04) | 25.83 (24.74 to 32.52) | -13.1% [-16.3, -9.0] | -3.83 [-5.02, -2.87] | +0.1% [-25.0, +23.0] |

`linear::run` is not a way to make code faster. Both programs run the same record loop, and no state of the protocol remains in the machine code. The compiler arranges the branches around the loop differently. The conclusion is that the protocol adds no cost.

In the later release build, both export functions were 564 bytes. Both had seven calls for vector growth, reservation and copying. There was no separate call or state for the scoped handle or receipt.

The export writes to memory. With a real file, writing would hide a difference of this size.

### Empty call

| Program | Plain, ns | Candidate, ns | Overhead [95% CI] | Added ns [95% CI] |
|---|---|---|---|---|
| Plain against itself | 0.77 (0.75 to 0.79) | 0.78 (0.75 to 0.80) | +0.4% [-0.0, +0.9] | +0.00 [-0.00, +0.01] |
| `no_alloc` | 0.79 (0.76 to 1.12) | 12.25 (11.94 to 12.34) | +1455.6% [+1014.5, +1474.0] | +11.45 [+11.16, +11.48] |
| Nested guards | 0.92 (0.75 to 1.11) | 23.64 (22.85 to 29.68) | +2809.5% [+2202.6, +2953.7] | +22.84 [+22.09, +24.51] |

### Start and first use

| Measurement | Result |
|---|---|
| Start to exit, plain | 1.04 (0.61 to 1.17) ms |
| Start to exit with a prepared main thread | 1.04 (0.59 to 1.52) ms |
| Difference of the pairs | 0.00 [-0.03, +0.03] ms |
| First `prepare_thread` on a new thread | 766 (531 to 1,022) ns |

The start includes the `taskset` command that selects the core. The cost of `prepare_thread` is too small to see in it.

## Work budgets

The [word scan](../measure/src/steps.rs) reads 16,383 ASCII letters and one
space. One operation returns the word before the space. The same worker runs
the plain scan, a scan with one [step](steps.md) per byte including the
space, and a scan that charges one step before the whole word.

Each pass scans the same warm input 256 times. Before measurement, each
process checks all 256 words against the input with the final space removed.
It also checks the exact charge for the pass (0, 4,194,304 or 256). Timed
processes repeat both checks on the last pass. The worker also checks that
the comparison rejects a word with the space attached and a count off by one.

One worker ran ten pairs per row. Each pair used the same core. The table
shows CPU nanoseconds per word in the fastest of 192 chunks. We computed
the time difference and percentage increase within each pair, then took
the median of each. The intervals resample whole pairs.

| Function placement | Charge | Plain, ns | With charge, ns | Added ns [95% CI] | Overhead [95% CI] |
|---|---|---|---|---|---|
| Aligned | Plain against itself | 3,404 | 3,473 | +66 [−52, +480] | +1.60% [−1.54, +14.43] |
| Aligned | Per byte | 3,565 | 6,519 | +2,971 [+2,148, +3,628] | +86.98% [+52.52, +104.76] |
| Aligned | Per word | 3,550 | 4,916 | +700 [−131, +1,423] | +15.45% [−3.38, +40.09] |
| Default | Plain against itself | 4,359 | 4,295 | +2 [−64, +689] | +0.06% [−1.46, +15.01] |
| Default | Per byte | 4,515 | 6,635 | +2,159 [+1,369, +3,144] | +47.56% [+30.08, +92.41] |
| Default | Per word | 3,513 | 4,773 | +351 [+3, +1,537] | +7.80% [+0.07, +45.07] |

Dividing the paired cost of 16,384 ticks by the byte count gives **0.181 ns
per byte** [0.131, 0.221] with aligned functions and **0.132 ns** [0.084,
0.192] with default placement. The one-minute load average ranged from
30.94 to 37.23 on 32 hardware threads. In both builds the interval for a
single tick per word overlaps the plain control. This run cannot resolve
that cost or establish which placement is faster.

Callgrind counted 131,095 instructions per word for the aligned plain scan,
213,019 with one tick per byte and 131,101 with one tick per word. These
are medians of three counts. Each count subtracts a one-pass process from
a three-pass process to remove startup and verification costs.

Run just this part with the following command.

```sh
cargo run --manifest-path measure/Cargo.toml --release --locked -- --only steps --out target/steps
```

### Charging a known number of items

The compiler vectorized a sum of 4,096 `u32` values with and without a
per-item tick. It processed four values per iteration with `tick`, and
eight with no charge or one `tick_n(4096)` before the loop. Charging the
batch through one loan or two nested loans also kept eight.

The input was 0 through 4,095 and the required sum was 8,386,560. A
budget of 4,095 must fail. Per-item ticks then spend 4,095 steps. The
batch spends zero. Choose a batch only when that is the required behavior.

Ten alternating pairs on one core used the ordinary release profile.
Each sample used the fastest of 64 chunks of 768 sums. The load average
was 18 to 19. Times are thread CPU nanoseconds per item. Instruction counts
subtract one pass from 129 passes and divide by the extra items.

| Charge | Plain, ns | Charged, ns | Change, ns [95% CI] | Instructions per item |
|---|---:|---:|---:|---:|
| Plain against itself | 0.0425 | 0.0421 | −0.0004 [−0.0015, +0.0014] | 0.884 |
| One tick per item | 0.0427 | 0.0907 | +0.0478 [+0.0458, +0.0490] | 1.774 |
| One batch | 0.0426 | 0.0441 | +0.0012 [−0.0003, +0.0021] | 0.891 |
| Batch in a loan | 0.0443 | 0.0436 | −0.0001 [−0.0011, +0.0014] | 0.893 |
| Batch in nested loans | 0.0422 | 0.0443 | +0.0021 [+0.0013, +0.0026] | 0.893 |

Nested loans took 4.9% longer than the plain sum in this build.
One loan and two loans had the same instruction count and the same
190-byte function size. The timings do not isolate a cost for a second loan.

## Lists in fixed storage

What [`Scratch`](scratch-memory.md) costs compared with other places for the same lists. None of these programs has a contract or the `Counting` wrapper, so the tables show the storage alone.

**In short**

- With the ordinary methods, `Scratch` is about as fast as new lists on the heap for real cache keys. It is a third faster for one long list.
- `try_push` and `try_extend` cost a little more. The cache keys take about 5% longer with them than on the heap, and many lists that grow in turn 20% longer. One long list takes 2.2 times as long, and a list with a known length 1.5 times.
- Lists on the heap that are cleared and used again win every comparison. `Scratch` takes 15% to 31% longer than they do, and 4 times as long for many lists that grow in turn.
- `bump-scope` is about 5% faster than `Scratch` for the keys and 14% faster for many lists. It continues on the heap when a chunk is full.

Choose `Scratch` for its fixed limit and for `no_alloc`, not for speed.

| Workload | One operation |
|---|---|
| Cache keys | One of 1,024 requests, in batches of 16. This is the program of [`fixtures/cache-key`](../fixtures/cache-key/src/lib.rs) with three lists and one key for each request |
| One list | 1 to 1,024 numbers, added one at a time to a list of unknown length |
| Known length | The same numbers, copied from an iterator that knows its length |
| Many lists | The same numbers, each added to one of 16 lists. All 16 grow in turn, which is the worst case for a buffer that is filled from front to back |

| Storage | How it is used |
|---|---|
| New lists | `Vec::new()` for every list, on `mimalloc` or on the allocator of the system (glibc) |
| Lists cleared and used again | The same vectors for all operations. They keep the capacity of the largest input |
| `Scratch`, ordinary methods | A buffer of 128 KiB, `push` and `extend` |
| `Scratch`, `try_` methods | The same buffer, `try_push` and `try_collect`. The keys use the functions of the fixture |
| `bump-scope` | One `Bump` that is reset after every operation or batch, `push` and `extend` |

Every process compares its keys and lists with an independent reference first, so all storage gives the same output. Overhead is relative to new lists on `mimalloc`. The buffers fit in the processor cache and are warm.

The whole part ran twice, to see which small differences come back. The tables show the second run and repeat the overhead of the first. **Instructions** are counted by `callgrind` in three more processes, without the start and the checks. They do not depend on other work on the machine.

### Cache keys

One thread:

| Storage | New lists, ns | This storage, ns | Overhead [95% CI] | First run [95% CI] | Instructions |
|---|---|---|---|---|---|
| New lists against themselves | 414.2 (411.7 to 426.6) | 411.8 (407.0 to 430.3) | -0.6% [-0.8, +0.1] | +0.2% [-0.3, +0.9] | 6,360 |
| New lists on the system allocator | 417.5 (414.1 to 427.7) | 432.7 (426.8 to 501.9) | +3.1% [+1.8, +6.2] | +2.4% [+1.2, +2.7] | 6,575 |
| Lists cleared and used again | 424.4 (412.7 to 428.4) | 370.6 (359.8 to 492.0) | -12.5% [-13.5, -11.8] | -12.9% [-13.3, -12.5] | 5,714 |
| `Scratch`, ordinary methods | 422.8 (415.5 to 431.3) | 427.2 (417.8 to 529.6) | +0.7% [-0.2, +2.0] | +1.4% [+0.8, +1.5] | 6,681 |
| `Scratch`, `try_` methods | 424.1 (415.8 to 427.8) | 446.0 (436.8 to 453.7) | +5.4% [+4.9, +5.8] | +4.9% [+4.2, +5.3] | 7,149 |
| `bump-scope` | 420.3 (413.5 to 432.5) | 405.3 (399.7 to 410.1) | -4.0% [-4.4, -3.0] | -4.5% [-5.0, -3.8] | 6,056 |

Four threads, each with its own storage:

| Storage | New lists, ns | This storage, ns | Overhead [95% CI] | First run [95% CI] | Throughput [95% CI] |
|---|---|---|---|---|---|
| New lists against themselves | 426.1 (420.0 to 438.5) | 427.8 (421.9 to 449.6) | +0.1% [-0.5, +1.4] | -0.1% [-2.8, +0.6] | -0.5% [-13.4, +0.8] |
| New lists on the system allocator | 426.3 (420.1 to 440.2) | 436.1 (432.3 to 443.4) | +1.8% [+0.6, +3.0] | +2.7% [+2.1, +3.1] | -2.0% [-3.1, +11.9] |
| Lists cleared and used again | 424.7 (419.7 to 440.9) | 370.0 (362.5 to 374.6) | -12.8% [-13.2, -12.2] | -13.1% [-13.3, -12.3] | +13.7% [+4.8, +17.8] |
| `Scratch`, ordinary methods | 430.9 (421.8 to 468.3) | 433.7 (421.9 to 468.9) | +0.5% [+0.3, +0.9] | +0.4% [+0.1, +0.9] | +3.3% [-7.2, +13.6] |
| `Scratch`, `try_` methods | 431.0 (425.6 to 457.5) | 454.8 (446.6 to 458.9) | +5.0% [+3.5, +5.8] | +5.2% [+5.1, +6.4] | -1.7% [-11.8, +5.0] |
| `bump-scope` | 428.7 (421.7 to 475.8) | 410.5 (403.5 to 448.0) | -4.4% [-6.8, -3.1] | -3.4% [-4.8, -2.9] | +4.6% [-20.3, +18.1] |

### One list

| Storage | New lists, ns | This storage, ns | Overhead [95% CI] | First run [95% CI] | Instructions |
|---|---|---|---|---|---|
| New lists against themselves | 283.1 (269.3 to 317.3) | 281.3 (272.9 to 285.9) | -0.8% [-2.3, +1.1] | +0.6% [-2.1, +2.7] | 6,971 |
| New lists on the system allocator | 278.2 (269.0 to 290.5) | 251.5 (249.9 to 253.6) | -9.5% [-11.6, -8.2] | -10.7% [-12.5, -8.6] | 7,148 |
| Lists cleared and used again | 280.0 (274.5 to 303.1) | 142.4 (139.9 to 147.2) | -49.2% [-50.0, -48.8] | -49.9% [-50.7, -49.0] | 4,854 |
| `Scratch`, ordinary methods | 280.0 (268.6 to 337.7) | 186.1 (183.0 to 190.7) | -33.4% [-35.2, -32.6] | -34.0% [-35.5, -33.0] | 5,979 |
| `Scratch`, `try_` methods | 287.1 (276.7 to 294.4) | 623.3 (619.4 to 1,092) | +121.3% [+116.7, +123.2] | +121.7% [+118.2, +131.1] | 24,765 |
| `bump-scope` | 284.2 (277.3 to 292.5) | 244.4 (240.7 to 249.3) | -14.2% [-14.8, -13.1] | -13.9% [-14.6, -12.5] | 5,539 |

### Known length

| Storage | New lists, ns | This storage, ns | Overhead [95% CI] | First run [95% CI] | Instructions |
|---|---|---|---|---|---|
| New lists against themselves | 28.66 (28.08 to 29.22) | 28.81 (26.76 to 29.58) | -0.2% [-2.8, +2.2] | +0.2% [-2.2, +2.4] | 582 |
| New lists on the system allocator | 28.24 (27.63 to 28.99) | 29.63 (29.00 to 30.15) | +5.2% [+3.9, +6.4] | +3.0% [+0.1, +3.7] | 655 |
| Lists cleared and used again | 28.50 (27.45 to 46.77) | 13.88 (13.34 to 19.54) | -51.8% [-52.7, -49.3] | -48.8% [-51.3, -46.8] | 275 |
| `Scratch`, ordinary methods | 28.26 (27.23 to 31.62) | 16.27 (15.74 to 17.52) | -42.3% [-43.4, -40.7] | -40.3% [-43.0, -37.1] | 434 |
| `Scratch`, `try_` methods | 27.99 (26.88 to 29.10) | 42.58 (42.07 to 43.37) | +52.2% [+50.7, +55.6] | +47.6% [+42.5, +50.1] | 995 |
| `bump-scope` | 28.03 (27.41 to 29.68) | 19.87 (19.52 to 20.93) | -28.8% [-30.2, -27.8] | -28.8% [-30.3, -27.4] | 399 |

### Many lists

| Storage | New lists, ns | This storage, ns | Overhead [95% CI] | First run [95% CI] | Instructions |
|---|---|---|---|---|---|
| New lists against themselves | 1,315 (1,303 to 1,350) | 1,314 (1,300 to 1,363) | -0.1% [-0.5, +0.6] | +0.1% [-0.1, +0.9] | 21,473 |
| New lists on the system allocator | 1,327 (1,311 to 1,358) | 2,262 (2,233 to 2,328) | +70.7% [+70.2, +71.4] | +70.1% [+68.9, +71.9] | 37,115 |
| Lists cleared and used again | 1,311 (1,298 to 1,321) | 301.9 (295.1 to 309.4) | -77.0% [-77.4, -76.5] | -76.9% [-77.2, -76.8] | 8,106 |
| `Scratch`, ordinary methods | 1,317 (1,293 to 1,353) | 1,200 (1,186 to 1,386) | -8.9% [-9.3, -8.2] | -9.3% [-9.8, -8.9] | 19,902 |
| `Scratch`, `try_` methods | 1,306 (1,301 to 1,339) | 1,576 (1,567 to 1,599) | +19.9% [+19.5, +20.5] | +19.3% [+8.3, +20.4] | 25,718 |
| `bump-scope` | 1,305 (1,300 to 1,341) | 1,034 (1,008 to 1,048) | -21.2% [-22.1, -20.4] | -21.0% [-21.7, -19.7] | 15,377 |

### Ordinary build

The same comparisons with one thread and without aligned functions:

| Storage | Cache keys | One list | Known length | Many lists |
|---|---|---|---|---|
| New lists against themselves | +0.1% [-0.3, +1.0] | -1.1% [-2.4, +1.1] | -1.0% [-3.2, +2.8] | +0.3% [-0.4, +0.8] |
| New lists on the system allocator | +0.5% [-0.1, +0.6] | -24.9% [-25.5, -23.9] | +1.3% [-1.4, +4.2] | +67.1% [+65.2, +68.5] |
| Lists cleared and used again | -12.4% [-12.6, -12.0] | -57.4% [-58.1, -56.6] | -48.1% [-51.1, -45.8] | -77.4% [-77.5, -77.2] |
| `Scratch`, ordinary methods | +0.6% [+0.2, +1.0] | -23.1% [-24.2, -21.0] | -41.8% [-45.2, -37.0] | -10.7% [-11.4, -10.1] |
| `Scratch`, `try_` methods | +6.0% [+4.0, +8.4] | +86.6% [+83.0, +88.8] | +45.8% [+40.6, +49.3] | +20.9% [+20.6, +21.2] |
| `bump-scope` | -5.5% [-5.9, -4.8] | -45.5% [-46.4, -45.1] | -29.9% [-32.1, -28.7] | -22.4% [-23.0, -22.0] |

The results for one list differ most. `bump-scope` is 14% faster than the heap with aligned functions and 46% faster here. `Scratch` is 33% and 23% faster. The machine code has another address in this build, which can have the same effect as in the [frame loop](#frame-with-the-loop-in-the-guarded-function). So one list has no clear winner between the two.

### What the `try_` methods cost

`try_push` takes exactly one more slot when the list is at the end of the used space. It then moves the end and counts the new bytes, for each value. `push` doubles the capacity instead and mostly only writes the value.

`try_extend` and `try_collect` reserve a known length once and copy the values in one loop. With an unknown length, each value costs about as much as with `try_push`.

The price buys two things. A full buffer is an error instead of an abort, and a single list uses no more than its own bytes. Reserve the space first if you know how many values will come, also when you add them with `try_push`.

### Bytes in use

These counts do not depend on the machine. A [test](../measure/tests/storage_use.rs) checks them for 1,024 numbers, which are 4,096 bytes.

| Lists | Method | Peak bytes |
|---|---|---|
| One | `try_push` | 4,096 |
| One, with 1,025 numbers | `push` | 8,192 |
| 16 that grow in turn | `try_push` | 8,128 |
| 16 that grow in turn | `push` | 7,936 |
| 16, reserved with `try_reserve_exact` | `try_push` | 4,096 |

New lists on the heap make 80 requests with 7,936 bytes for the 16 lists. They can give the old blocks back while they grow, and `Scratch` cannot reuse most of them before the lists are gone.

## Builds

The program is the `frame-renderer` fixture. The plain version has the same code without Bloodlust. Every build has its own target directory, four jobs, and no compiler cache. An edit changes one helper function in the `palette` crate, and each value is the average of four edits. The built program must show the edit.

The first six rows use stable Rust. The last three use the pinned nightly compiler. The first of these shows the noise. In the other two, the baseline is a clean build of the version with contracts, and the candidate is a clean `cargo bloodlust check` of the same target.

### CPU time of all processes, seconds

| Build | Baseline | Candidate | Overhead [95% CI] | Difference [95% CI] |
|---|---|---|---|---|
| `cargo check`, clean | 1.45 (1.31 to 1.71) | 5.90 (5.39 to 6.68) | +290.6% [+279.5, +350.4] | +4.59 [+3.99, +5.07] |
| `cargo check`, one helper edit | 0.08 (0.07 to 0.09) | 0.09 (0.08 to 0.11) | +10.7% [+2.8, +51.7] | +0.01 [+0.00, +0.04] |
| `cargo build`, clean | 1.71 (1.41 to 2.39) | 6.73 (5.49 to 10.19) | +293.6% [+289.4, +326.4] | +5.02 [+4.08, +7.80] |
| `cargo build`, one helper edit | 0.12 (0.10 to 0.17) | 0.14 (0.13 to 0.21) | +21.4% [-19.7, +57.9] | +0.04 [-0.03, +0.05] |
| `cargo build --release`, clean | 5.17 (5.02 to 5.24) | 12.02 (10.83 to 12.73) | +136.7% [+109.5, +149.1] | +6.86 [+5.66, +7.56] |
| `cargo build --release`, one helper edit | 0.23 (0.21 to 0.24) | 0.27 (0.25 to 0.29) | +17.2% [+9.3, +25.3] | +0.04 [+0.02, +0.06] |
| Pinned release build against itself | 12.66 (11.59 to 13.96) | 12.23 (9.50 to 13.73) | -1.6% [-30.4, +0.6] | -0.23 [-4.15, +0.08] |
| `cargo bloodlust check`, dev, against a pinned build | 9.06 (7.20 to 9.34) | 9.28 (8.80 to 9.41) | +2.5% [-4.9, +22.2] | +0.23 [-0.46, +1.60] |
| `cargo bloodlust check`, release, against a pinned build | 12.09 (11.64 to 15.55) | 12.25 (11.18 to 16.06) | +1.3% [-6.1, +8.1] | +0.16 [-0.76, +0.95] |

### Elapsed time, seconds

| Build | Baseline | Candidate | Overhead [95% CI] | Difference [95% CI] |
|---|---|---|---|---|
| `cargo check`, clean | 1.16 (1.05 to 1.39) | 2.19 (2.02 to 2.47) | +81.0% [+77.2, +106.0] | +1.03 [+0.88, +1.23] |
| `cargo check`, one helper edit | 0.08 (0.08 to 0.09) | 0.09 (0.08 to 0.11) | +12.5% [+5.4, +50.0] | +0.01 [+0.00, +0.04] |
| `cargo build`, clean | 1.40 (1.14 to 2.31) | 2.55 (2.08 to 5.09) | +92.3% [+82.1, +120.3] | +1.20 [+0.94, +2.78] |
| `cargo build`, one helper edit | 0.15 (0.11 to 0.34) | 0.17 (0.16 to 0.40) | +16.9% [-31.2, +53.3] | +0.05 [-0.07, +0.06] |
| `cargo build --release`, clean | 5.90 (5.12 to 6.24) | 6.33 (5.44 to 9.05) | +6.2% [+1.4, +55.0] | +0.32 [+0.09, +3.21] |
| `cargo build --release`, one helper edit | 0.39 (0.37 to 0.44) | 0.44 (0.36 to 0.48) | +17.9% [-16.4, +24.4] | +0.07 [-0.07, +0.09] |
| Pinned release build against itself | 5.37 (4.85 to 6.99) | 5.13 (3.73 to 6.13) | -6.6% [-28.0, +4.3] | -0.36 [-1.45, +0.23] |
| `cargo bloodlust check`, dev, against a pinned build | 3.65 (3.57 to 4.91) | 3.82 (3.65 to 7.77) | +6.7% [-14.5, +58.2] | +0.24 [-0.65, +2.86] |
| `cargo bloodlust check`, release, against a pinned build | 5.19 (4.76 to 8.13) | 5.39 (4.88 to 11.08) | +3.9% [-37.6, +51.4] | +0.20 [-3.06, +3.76] |

Contracts clearly raise the CPU time of clean stable builds, and in dev also the elapsed time. In release, other work hides most of it, because the build runs several jobs at once. After an edit, the difference is at most a few hundredths of a second in most rows. The elapsed times of the check vary too much to rule out a difference of several seconds.

### Memory of the largest process, MiB

| Build | Baseline | Candidate | Overhead [95% CI] | Difference [95% CI] |
|---|---|---|---|---|
| `cargo check`, clean | 208.9 (207.3 to 209.2) | 310.4 (309.2 to 313.5) | +49.5% [+48.1, +50.1] | +102.50 [+100.36, +104.60] |
| `cargo check`, one helper edit | 84.52 (84.29 to 84.56) | 91.87 (87.81 to 92.09) | +8.8% [+4.1, +8.9] | +7.43 [+3.48, +7.54] |
| `cargo build`, clean | 207.7 (207.3 to 208.3) | 312.1 (310.1 to 314.1) | +50.3% [+49.3, +51.1] | +104.37 [+102.40, +106.27] |
| `cargo build`, one helper edit | 98.28 (96.77 to 98.74) | 104.3 (100.6 to 106.4) | +5.8% [+2.6, +7.8] | +5.72 [+2.58, +7.65] |
| `cargo build --release`, clean | 205.0 (203.1 to 209.2) | 306.6 (305.1 to 311.1) | +50.5% [+47.3, +51.8] | +102.71 [+98.91, +106.09] |
| `cargo build --release`, one helper edit | 116.0 (114.9 to 116.6) | 120.7 (117.9 to 122.4) | +4.0% [+1.3, +5.0] | +4.67 [+1.47, +5.75] |
| Pinned release build against itself | 321.0 (318.9 to 321.4) | 320.7 (318.0 to 322.7) | +0.1% [-0.9, +0.8] | +0.45 [-3.02, +2.50] |
| `cargo bloodlust check`, dev, against a pinned build | 325.1 (322.9 to 331.2) | 326.7 (325.0 to 328.1) | +0.5% [-1.9, +1.2] | +1.76 [-6.17, +3.83] |
| `cargo bloodlust check`, release, against a pinned build | 319.6 (319.0 to 323.4) | 321.9 (318.2 to 323.3) | +0.6% [-0.9, +1.2] | +1.85 [-3.02, +3.84] |

This is the largest single process and not the sum of processes that run at the same time.

### Where the build cost comes from

In the original study a clean build of Bloodlust alone took about 7 CPU seconds, the median of three builds. The `syn` parser takes about two fifths of it. Another two fifths go to `proc-macro-crate` and the TOML parser it needs. The macro uses them to find the name under which a package depends on Bloodlust. Cargo builds all of this once for each target directory and profile, so an edit does not repeat it.

The original cost of resolving the name puts the most a replacement could save at about 3 CPU seconds.

### Macro dependencies after 0.3.0

Borrowing the parsed attributes lets the macro use `syn` without its clone
implementations. It also skips the extra traits and derive support.
The largest clear gain was on a clean release build. The dev and edit
comparisons were inconclusive.

The same renderer and four helper edits as above ran in six alternating
pairs per profile, with the original runtime on both sides. Each clean
build had new target and build directories and both compiler caches were
off. Cargo used four jobs on the same four cores. One-minute load was
18 to 33. Values are median process-tree CPU seconds. Intervals resample
whole pairs.

| Build | Before, s | After, s | Change, s [95% CI] |
|---|---:|---:|---:|
| Clean dev against itself | 6.453 | 6.327 | −0.010 [−0.915, +0.494] |
| Clean dev | 6.014 | 5.956 | −0.131 [−0.976, +0.137] |
| Clean release against itself | 8.628 | 8.297 | +0.010 [−0.594, +0.311] |
| Clean release | 8.699 | 7.057 | −0.927 [−1.925, −0.305] |
| Dev edit against itself | 0.129 | 0.145 | +0.004 [−0.002, +0.020] |
| Dev edit | 0.158 | 0.155 | +0.001 [−0.038, +0.033] |
| Release edit against itself | 0.194 | 0.208 | +0.006 [−0.012, +0.032] |
| Release edit | 0.194 | 0.175 | −0.004 [−0.029, +0.015] |

The cost of finding a renamed dependency remains. Contracts without a
runtime guard already skip the lookup. Those with a guard must also
resolve inherited, target-specific and development dependencies. The
existing resolver used 2.95 million of 541 million instructions when
compiling metadata for 400 guarded functions with dependencies built.
Replacing it would mainly affect clean builds.

### Expanding 400 contracts

The test crate calls 400 functions in order. Function number `i` adds
`i` to its input. Each has `no_alloc`, none can inline, and the program
must print 79,800. Each build recompiles the consumer with dependencies
already built and incremental compilation off. The comparison uses four
fixed cores for builds and one for metadata alone.

Changing parser features alone gave no clear gain on this input. Over
12 pairs, dev builds increased by 25 ms [−8, +43] and release builds
changed by 0 ms [−22, +24]. The next test isolated the duplicate
contract check. The macro now waits until it finds a possible attribute
before it formats tokens for comparison. It still searches nested groups.

| CPU ms for 400 functions | Before | After | Change [95% CI] |
|---|---:|---:|---:|
| Dev against itself | 135.5 | 133 | −1.5 [−5, +3] |
| Dev | 134 | 132 | −4 [−7, −2] |
| Release against itself | 183 | 182.5 | −1 [−2, +1] |
| Release | 180 | 181 | −3 [−6, 0] |
| Metadata against itself | 63.5 | 63 | 0 [−1, +1] |
| Metadata | 63.5 | 60.5 | −4 [−7, −2.5] |

There were 24 alternating pairs per build profile and 32 for metadata.
Load was 9 to 13. Callgrind counted 47.6 million instructions for the
duplicate check before and 13.1 million after. The whole metadata compile
fell from 541 million to 507 million. The release build interval still
includes no change.

With all changes together, writing out the equivalent guards by hand
gave a reference for the cost of the attribute itself. Over 12 pairs at
load 11 to 14, the attribute added 32 ms [25.5, 41.5] in dev and 22 ms
[16.5, 27] in release. That is **80 µs per function in dev and 55 µs in
release**. The written-out version against itself changed by −1.5 ms
[−14.5, +2.5] and +4 ms [−8.5, +16], respectively. This estimate includes
the difference in parsing the two source forms.

### Checker

| Build | CPU s | Elapsed s | Largest process, MiB |
|---|---|---|---|
| Cold | 49.87 (41.62 to 53.72) | 14.34 (11.44 to 15.06) | 486.5 (484.6 to 489.8) |
| After one edit in its library | 16.73 (13.36 to 17.84) | 5.90 (4.59 to 6.30) | 375.9 (371.6 to 377.2) |
| Unchanged, nothing compiled | 0.05 (0.03 to 0.06) | 0.05 (0.04 to 0.07) | 32.91 (32.36 to 33.14) |

| Disk use | MiB |
|---|---|
| Release build of the checker | 81.3 |
| Clean dev build, plain | 15.7 |
| Clean dev build, contracts | 57.7 |
| Clean release build, plain | 9.7 |
| Clean release build, contracts | 44.7 |
| Pinned dev build | 41.9 |
| Dev check, largest size seen | 42.1 |
| Pinned release build | 36.3 |
| Release check, largest size seen | 36.5 |

| Program | MiB |
|---|---|
| `cargo-bloodlust` | 2.72 |
| `bloodlust-driver` | 0.82 |
| Release program, plain | 0.63 |
| Release program, contracts | 0.64 |

In dev and in release, the graph of this program has 42 nodes and 52 edges. All 3 contracts are known and none is unknown. The numbers do not show how the check scales to a much larger graph.

## Environment

| Part | Value |
|---|---|
| Processor | AMD Ryzen 9 9950X, 16 cores with 2 threads each |
| Frequency | `powersave` governor, boost on |
| Memory | 59 GiB |
| System | Linux 7.0.0-44-generic |
| Load average | 14 to 44 in the runtime part, 17 to 63 in the build part, 9 to 28 in both runs of the storage part |
| Stable compiler | `rustc 1.101.0`, commit `4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25`, LLVM 23.1.8 |
| Pinned compiler | `rustc 1.102.0-nightly`, commit `ac8310ba643a3796cbe77d2e06944d7c8513999f`, LLVM 23.1.5 |
| Allocator | `mimalloc` 0.1 in every program, inside `Counting` where the program has a wrapper |
| Flags | Release profile. `-Cllvm-args=-align-all-functions=6` except where a table says otherwise |
| Source | `381e8c90205d30da45eaa8e86a85615413d4284a`, nothing uncommitted |
| Source of the storage part | `686b28f178d3009ce1e8f95f588ef7afde20c8b7`, nothing uncommitted |
| Source of the steps part | `89ba7cee906665ec35b225ea3f90b5ceaddd45dc`, nothing uncommitted, load average 36.03 at the start |
| Arena | `bump-scope` 3.0.4 |
| Instruction counts | `valgrind` 3.26.0 |

| Lockfile | SHA-256 |
|---|---|
| `Cargo.lock` | `10a703d10128ce00aa43f6fdf56f11b346461d1b535468d34db80db0242e5d43` |
| `checker/Cargo.lock` | `a7f85a0129f08d2f0eef3142b108101ca0a8dc393881ba086d9070038d2fdf73` |
| `fixtures/Cargo.lock` | `057c8bee6111b50fd0ef1c21d6cc6cba0e1955bfca40f486cd6bb9e14435ff30` |
| `measure/Cargo.lock` | `3829a625300e5577b71b4ed819305febf0595d1bbc2df811292dd781f78a67da` |
| `fixtures/Cargo.lock`, storage part | `1f628bdc565f5004b9a513c1195a70fec1fadc185a00c48d391cd0bee84fd9a1` |
| `measure/Cargo.lock`, storage part | `785257e0cf2e5e850c8a9b1d015bbb35e37ed6473831c0e56b2936fd9e825f4f` |
| `fixtures/Cargo.lock`, steps part | `1f628bdc565f5004b9a513c1195a70fec1fadc185a00c48d391cd0bee84fd9a1` |
| `measure/Cargo.lock`, steps part | `785257e0cf2e5e850c8a9b1d015bbb35e37ed6473831c0e56b2936fd9e825f4f` |

## Limits

- One machine and one processor model. The slow loop addresses can differ on another processor.
- The machine was shared and busy. The intervals show the remaining noise, and small differences can be hidden in it.
- The plain programs cannot count their allocations. Their results are checked by content only.
- Five pairs are few for builds, so their intervals are rough.
- Up to four threads were measured, each with its own data.
- The instruction counts come from a simulated processor without AVX-512. On the real one, a copy of memory can take other instructions.
- The lists hold bytes, numbers and small structs, up to 4 KiB each. Larger lists that leave the processor cache were not measured.

## Run it again

```sh
cargo run --manifest-path measure/Cargo.toml --release --locked -- --out target/measure
```

The command runs the original workloads. The additional allocation, placement, sum and macro comparisons above used separate test programs.

The original study takes about 17 minutes and needs Linux, `taskset`, `valgrind`, and the [pinned toolchain](cli.md#requirements). Set `BLOODLUST_PIN_HOME` if the toolchain is in its own rustup home.

`--quick` checks the workers with short runs and skips instruction counts and build measurements. To measure one part, use `--only runtime`, `--only steps`, `--only storage` or `--only builds`. The steps and storage parts need `valgrind`.

The output directory receives `environment.json` and the tables in `summary.md`. Each part writes its own samples and statistics, for example `steps.jsonl` and `steps-summary.json`.
