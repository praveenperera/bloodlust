# Performance

What contracts, work budgets and fixed storage cost at run time, and what a contract costs at build time. Measured on one machine on December 26, 2026, and the lists on December 27.

- **A guard costs about 12 ns per call, and two nested guards about 23 ns.** On a function that takes 2 µs, that is too small to separate from noise. On a function that only copies a few hundred bytes, it is 2.5 times the original time.
- **A guard can also move the code behind it.** In the ordinary release build, a hot loop in the same function as its guard ran 48% slower in two of three guarded programs. The loop had landed on a slow address. The same loop is just as slow there without a guard.
- **The `Counting` wrapper costs about 1.7 ns per allocation when nothing is measured,** and about 3 ns with four threads. On a program that does little except allocate, that is 14% and 25%. On the frame workload it is not measurable.
- **`effects()` alone costs nothing at run time.** It adds no guard.
- **The scoped protocol of `linear::run` adds no cost.**
- **One tick per byte added 0.132 ns per byte in the ordinary release build** of the [word scan](#work-budgets). A single tick per word was too small to separate from noise.
- **Lists in `Scratch` cost about as much as new lists on the heap.** This holds for the ordinary methods in a real program. `try_push` and `try_extend` take about 5% longer there, and 1.5 to 2.2 times as long when a program only fills one list. [Lists in fixed storage](#lists-in-fixed-storage) has the details.
- **Vectors that are cleared and used again are faster than `Scratch`** in every comparison.
- **A clean build takes about 5 CPU seconds longer in dev and 7 in release,** mostly for the dependencies of the macro. After an edit, the difference is 0.01 to 0.04 CPU seconds.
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

**Samples.** One process gives one value, because repeated calls in one process are not independent. A runtime comparison has 10 pairs of processes and a build comparison has 5. The order alternates within the pairs. Both runs of a runtime pair use the same CPU cores.

**Main number.** The machine was busy with other work. A program on the other hardware thread of a core slows this one by about half, and it can only add time. Runtime tables therefore show the thread CPU time per operation in the fastest of 192 chunks of about 1 ms (96 for the empty call). Throughput counts all completed operations and includes the disturbance.

**Reading the tables.** Values are medians with the full range. Overhead is the median of the paired differences, so it can differ from the difference of the two medians. Intervals are 95% bootstrap intervals over whole pairs. Plain against itself shows the noise. An overhead inside that range is not a finding.

## Runtime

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

## Where the runtime cost comes from

These findings come from the machine code of the measured programs.

**Idle wrapper.** Every allocation reads the state of the thread before it reaches the real allocator. It copies the whole 32-byte state and calls a function that then finds nothing to record. Freeing memory does not do this.

**Guard.** Entering and leaving are two function calls. Both copy state of the thread and check whether the thread is panicking.

**Possible improvements.** None of these has been tried.

- Test in the inlined part of the wrapper whether a measurement is active, and call the function only then. This should remove most of the idle cost.
- Store the depth, requests and bytes in separate fields, so that a guard copies less.
- Allow the compiler to inline the usual path of entering and leaving a guard.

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

A clean build of Bloodlust alone takes about 7 CPU seconds, the median of three builds. The `syn` parser takes about two fifths of it. Another two fifths go to `proc-macro-crate` and the TOML parser it needs. The macro uses them to find the name under which a package depends on Bloodlust. Cargo builds all of this once for each target directory and profile, so an edit does not repeat it.

A smaller way to find the name would remove up to 3 CPU seconds from a clean build. An example is an explicit path in the attribute. This has not been tried.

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

### Repeated checks after 0.3.1

On the largest library, a second check used about **70% less CPU time**.
The saving held after editing either the target or a dependency. The
[private cache](cli.md#dependency-cache) grew from 99 to 277 MiB in dev
and from 154 to 331 MiB in release. The first check took 9% more CPU in
dev and 7% more in release by paired median. Both intervals include zero.
Peak memory of the largest process rose by 44 MiB on that first check.
On an unchanged dev check it fell from 1,071 to 915 MiB.

The renderer showed no clear saving. After a target edit its median rose
from 0.18 to 0.24 CPU seconds in dev and from 0.22 to 0.29 in release.
Its dev cache grew from 45 to 46 MiB. Axum's grew from 82 to 112 MiB
and library A's from 106 to 119 MiB.

#### What the comparisons measure

Each check used a release checker, Rust 1.101.0 on Linux x86-64, one Cargo
job and the same logical CPU on a shared Ryzen 9 9950X. The one-minute
load ranged from 8 to 87 in dev and 10 to 25 in release. The profile in
the table is the **consumer's**. Each run checked a fixed inventory and
wrote a new JSON result. The renderer passed all three contracts. Axum
0.8.9 passed one added `effects(), no_alloc` contract that calls
`StatusCode::as_u16`. Library A failed 16 of 29 and B failed one of two.
The two libraries are private. A finding counts as the expected outcome
on these inputs.

Five blocks alternated the order of the programs. Each started with a
separate empty cache, repeated the check, added `const _: u32 = 10;` to
the target and then added it to a local dependency. In order of the
inputs above the dependencies were the palette crate, axum-core 0.5.6,
bytemuck 1.25.2 and a trigonometry library. The target edit stayed in place.

- **Reuse** compares the same rules (version 8) with and without rustc
  incremental queries for the selected target. Both already reuse
  dependencies. Times list the original first. The checker reads a
  fresh request and checks the full contract graph each time.
- **Self** repeats the original binary in the same block to show noise.
- **Versions** compares 0.2.1 with the checker and runtime code published
  in 0.3.1, before query reuse. The measurement used the 0.3.0 tag,
  which had the same executable code. Each checker used its matching
  library and macro. This comparison includes the new generic, copy and
  step rules together. It cannot price each rule separately.

Times are median user plus system CPU seconds for the process tree.
Each percentage is the median of the five paired changes, so it can
differ from a ratio of medians. Brackets give 95% percentile bootstrap
intervals with whole pairs resampled. With five pairs these are the two
extreme paired changes. A negative value means less CPU time.

| Profile | Input | Check | CPU comparison, s | Reuse, % | Self, % | 0.2.1 → 0.3.1, s | Versions, % |
|---|---|---|---:|---:|---:|---:|---:|
| dev | B against itself | Warm | 7.97 → 8.10 | — | −2 [−6, +2] | — | — |
| dev | Axum | Cold | 10.97 → 11.14 | +2 [−25, +15] | −1 [−8, +2] | 11.15 → 10.96 | 0 [−3, +11] |
| dev | Axum | Warm | 1.4 → 0.52 | −63 [−78, −60] | +1 [−1, +18] | 1.4 → 1.49 | +3 [−10, +10] |
| dev | Axum | Target | 1.4 → 0.52 | −63 [−75, −45] | +1 [−5, +38] | 1.43 → 1.44 | −1 [−28, +8] |
| dev | Axum | Dependency | 1.89 → 0.99 | −47 [−64, −26] | −1 [−7, +34] | 1.83 → 1.91 | −1 [−19, +8] |
| dev | B | Cold | 15.69 → 17.26 | +9 [−9, +19] | 0 [−14, +46] | 15.69 → 15.59 | −2 [−5, +41] |
| dev | B | Warm | 7.97 → 2.53 | −69 [−73, −67] | −2 [−6, +2] | 7.86 → 7.87 | 0 [−2, +24] |
| dev | B | Target | 8.37 → 2.49 | −71 [−79, −67] | −5 [−33, 0] | 7.8 → 8.13 | +3 [+3, +5] |
| dev | B | Dependency | 7.83 → 2.49 | −68 [−71, −68] | +1 [0, +18] | 7.78 → 7.98 | +2 [−12, +9] |
| dev | Renderer | Cold | 5.07 → 4.93 | −3 [−5, +4] | −1 [−7, +5] | 4.89 → 4.98 | +3 [−2, +8] |
| dev | Renderer | Warm | 0.19 → 0.22 | 0 [−29, +36] | −6 [−26, +12] | 0.18 → 0.18 | +13 [−6, +18] |
| dev | Renderer | Target | 0.18 → 0.24 | +33 [0, +68] | +11 [0, +22] | 0.19 → 0.17 | −9 [−16, 0] |
| dev | Renderer | Dependency | 0.22 → 0.22 | −5 [−34, +16] | −5 [−29, +16] | 0.21 → 0.21 | 0 [−6, +5] |
| dev | A | Cold | 13.57 → 13.59 | 0 [−3, +3] | +1 [−4, +19] | 13.28 → 13.39 | 0 [0, +42] |
| dev | A | Warm | 0.66 → 0.42 | −38 [−59, −18] | −5 [−33, +2] | 0.67 → 0.65 | −2 [−14, +112] |
| dev | A | Target | 0.67 → 0.45 | −36 [−50, −30] | −2 [−22, +1] | 0.64 → 0.65 | 0 [−3, +54] |
| dev | A | Dependency | 0.85 → 0.6 | −28 [−43, −27] | −6 [−22, 0] | 0.8 → 0.79 | 0 [−2, +73] |
| release | B against itself | Warm | 8.68 → 8.84 | — | +1 [−27, +9] | — | — |
| release | Axum | Cold | 12.39 → 12.38 | 0 [−2, +72] | +6 [+4, +18] | 12.02 → 12.63 | +2 [−8, +14] |
| release | Axum | Warm | 1.72 → 0.61 | −66 [−70, −62] | +10 [−45, +19] | 1.52 → 1.61 | +1 [−7, +9] |
| release | Axum | Target | 1.65 → 0.6 | −63 [−66, −62] | +5 [−42, +20] | 1.51 → 1.67 | +2 [−6, +11] |
| release | Axum | Dependency | 2.27 → 1.19 | −48 [−56, −37] | +1 [−41, +14] | 2.07 → 2.04 | −2 [−5, +7] |
| release | B | Cold | 18.04 → 19.38 | +7 [−17, +8] | −2 [−17, +4] | 17.71 → 18.27 | 0 [−6, +4] |
| release | B | Warm | 8.68 → 2.62 | −70 [−72, −69] | +1 [−27, +9] | 8.67 → 8.82 | −2 [−5, +7] |
| release | B | Target | 9.68 → 2.7 | −69 [−74, −66] | −9 [−31, +2] | 8.91 → 9.15 | +3 [−19, +28] |
| release | B | Dependency | 8.47 → 2.84 | −67 [−68, −61] | +4 [−32, +13] | 8.66 → 9.48 | +6 [−22, +27] |
| release | Renderer | Cold | 7.2 → 6.99 | −1 [−9, +8] | 0 [−9, +6] | 7.39 → 6.99 | +9 [−8, +26] |
| release | Renderer | Warm | 0.22 → 0.26 | −11 [−26, +50] | −5 [−24, +5] | 0.26 → 0.21 | −19 [−46, +6] |
| release | Renderer | Target | 0.22 → 0.29 | +6 [−5, +105] | +10 [−20, +32] | 0.2 → 0.21 | 0 [−42, +18] |
| release | Renderer | Dependency | 0.23 → 0.24 | +5 [−14, +35] | +17 [−31, +48] | 0.24 → 0.22 | 0 [−31, +11] |
| release | A | Cold | 15.33 → 14.96 | +1 [−3, +3] | −6 [−10, +5] | 14.84 → 15.05 | +2 [−4, +8] |
| release | A | Warm | 0.73 → 0.5 | −36 [−47, −12] | −6 [−13, +1] | 0.76 → 0.78 | 0 [−9, +5] |
| release | A | Target | 0.73 → 0.5 | −34 [−38, −24] | −7 [−9, −1] | 0.74 → 0.71 | −1 [−5, +3] |
| release | A | Dependency | 0.88 → 0.68 | −22 [−26, −20] | −1 [−10, 0] | 0.98 → 0.82 | −15 [−22, −1] |

The version comparison shows no consistent change across inputs. The
target edit on B in dev rose 3.4% [2.6, 4.6] and the dependency edit on A
in release fell 14.7% [−21.6, −1.3]. Neither repeated in the other profile.
In separate dev samples, analysis on A went from 8.8 to 28.2 ms, including
7.2 ms in the new solver. B went from 13.8 to 13.5 ms.

All 800 checks had distinct run IDs within each profile and matched their
respective reference reports apart from that ID. Across the control suite
both checkers ran all 562 controls. All 88 JSON files matched byte for byte
after excluding only the run ID, including the two build errors. A further
test changed a loop charge from one to zero without changing the file size
or modification time. The warm check reported the same failure as a clean
check and passed again when the charge was restored.

#### What still takes time

In a separate sample, CPU clocks measured the selected driver process,
including rustc, and the analysis inside it. On B in dev, a warm check went
from 7.75 to 2.42 s. Of that, rustc outside the analysis went from 7.43 to
2.07 s, analysis from 14 to 16 ms and the rest of the command, including
Cargo, from 308 to 334 ms. In release the same parts went from 11.13 to
2.17 s, 24 to 16 ms and 500 to 403 ms. The one-minute load was 11 to 22.
These individual samples locate costs. Use the paired times above for gains.

Callgrind 3.26 counted instructions in the selected driver, including rustc,
on unchanged dev inputs. Axum went from 9.70 to 2.16 billion, A from
2.56 to 1.25 billion and B from 39.02 to 12.78 billion. Running the Axum
control twice gave 9.7009 and 9.7007 billion. The renderer fell from 117 to
96 million, but the driver accounted for only 21 ms of a 190 ms check.

On B in dev, opening and publishing the cache went from 57 to 150 ms.
Hashing the build directory before and after the check accounted for
47 and 140 ms of those totals. Hashing tracked input files took 0.25 ms.
Writing the driver report, reading it back and writing the result took
0.18, 0.11 and 0.20 ms with reuse. Skipping verification would lose the
check for modified artifacts. Changing the report format would save
little here.

#### How analysis grows

These are medians of three warm dev runs before query reuse, with process
CPU timers in the checker and a one-minute load of 24 to 31. Arithmetic
contracts each add a constant. Each metered loop calls `Steps::tick` once
per iteration. The generic input has one root and a chain of calls that
pass a type parameter along. Each binary target has one empty contract.
All roots passed. Memory is the largest process's peak resident size.

All times are CPU milliseconds. Analysis includes discovery, the walk,
the bounds solver and report creation. Counts and the step index are
parts of the solver. Counts cover allocations, copies and relocations.
Times for several targets sum across drivers. Columns overlap.

| Input | Size | Whole check | Analysis | Walk | Solver | Counts | Step index | MiB |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Same 512 loops, range | 512 | 340–410 | 38.5–51.4 | 13.2–15.3 | 21.7–30.9 | 13.9–19.6 | 2.50–3.71 | 117–118 |
| Arithmetic | 32 | 140 | 0.94 | 0.47 | 0.17 | 0.11 | 0.02 | 77 |
| Arithmetic | 128 | 150 | 2.09 | 0.97 | 0.56 | 0.37 | 0.06 | 79 |
| Arithmetic | 512 | 240 | 6.69 | 3.01 | 2.31 | 1.47 | 0.24 | 85 |
| Metered loops | 32 | 290 | 5.07 | 2.21 | 2.24 | 1.43 | 0.27 | 84 |
| Metered loops | 128 | 230 | 10.67 | 4.04 | 5.54 | 3.60 | 0.65 | 90 |
| Metered loops | 512 | 340 | 43.72 | 15.06 | 24.32 | 15.73 | 2.94 | 117 |
| Generic depth | 16 | 210 | 0.92 | 0.51 | 0.16 | 0.10 | 0.02 | 70 |
| Generic depth | 64 | 210 | 1.91 | 1.00 | 0.56 | 0.36 | 0.06 | 70 |
| Generic depth | 256 | 230 | 5.89 | 2.99 | 2.21 | 1.44 | 0.26 | 74 |
| Binary targets | 2 | 150 | 0.74 | 0.41 | 0.03 | 0.01 | 0.01 | 68 |
| Binary targets | 8 | 220 | 2.71 | 1.50 | 0.11 | 0.04 | 0.02 | 66 |
| Binary targets | 16 | 370 | 5.31 | 3.01 | 0.21 | 0.08 | 0.04 | 66 |

At 512 loops the checker also spent 0.71 ms resolving step charges.
Reading and decoding that report varied from 1.55 to 93.45 ms. Three
samples cannot establish a stable saving on that input. Even removing
the entire solver would save only 1.8 ms on B's warm dev check.

### Building the checker after 0.3.1

Turning off local thin LTO (link-time optimization within a crate) in
the checker's release profile cut **clean install CPU time by 20%**.
A rebuild after a checker library edit used 32% less CPU. The two installed
binaries grew from 7.66 to 8.98 MiB together. This profile belongs to the
checker workspace. It does not affect programs that use Bloodlust.

Each clean run installed both binaries with `cargo install --path checker
--locked --all-features --offline` into an empty root with fresh target
and build directories. Sources were already downloaded. Compiler wrappers
were off. Cargo used four jobs on the same four logical CPUs. The one-minute
load was 12 to 20. The rebuild test changed an integer constant in the
checker library, ran `cargo build --release --locked --all-features` and
repeated the build without an edit. Load was 11 to 14. Both tests used
the same compiler and five alternating blocks as the checks above.

| Operation and setting | CPU s | Paired change, % [95% CI] | Elapsed s | Largest process, MiB |
|---|---:|---:|---:|---:|
| Clean install, default release | 63.99 | — | 19.34 | 621 |
| Same install against itself | 64.23 | +1.2 [−3.7, +5.5] | 19.21 | 621 |
| Clean install, LTO off | 51.15 | −19.9 [−22.1, −16.6] | 15.77 | 625 |
| Clean install, optimization level 1 | 51.12 | −20.7 [−21.0, −20.1] | 15.86 | 558 |
| Clean install, level 2 and dependencies at 1 | 74.59 | +16.7 [+13.0, +21.9] | 22.64 | 623 |
| Clean install, four diagnostic dependencies at 0 | 60.63 | −4.5 [−8.1, +4.1] | 18.44 | 619 |
| Library edit, default release | 34.94 | — | 12.15 | 612 |
| Same edit against itself | 35.02 | −0.9 [−6.1, +7.5] | 12.39 | 612 |
| Library edit, LTO off | 23.62 | −32.4 [−36.8, −27.2] | 9.14 | 612 |
| Unchanged, default release | 0.02 | — | 0.03 | 34 |
| Unchanged against itself | 0.02 | 0 [−33, +50] | 0.03 | 34 |
| Unchanged, LTO off | 0.02 | 0 [−33, +50] | 0.03 | 34 |

Level 1 saved about as much CPU, but produced 9.51 MiB of binaries.
Disabling LTO kept level 3 and gave the smaller pair. A separate build
with per-process timers spent 21.64 CPU seconds in the checker library,
20.72 in the driver and 9.28 in `object`, `backtrace`, `gimli` and
`tracing-subscriber`. Lowering optimization for just those four had no
clear benefit. The checker keeps the default error reporting features.
The two versions of `cpufeatures` required by the hash libraries took
about 0.01 CPU seconds together.

With query reuse on, five more alternating blocks found no clear change
to the cost of running the checker. On B the warm dev median went from
2.55 to 2.77 s (+3% paired [−8, +24], self −3% [−6, +1]). Release stayed
at 2.54 s (0% [−16, +10], self −6% [−18, +4]). Paired changes on the other
three inputs ranged from −6% to +2%, all within noise. Load was 8 to 19.
All 192 checks matched their reference reports. The combined changes
also passed the same byte comparison on all 88 control files.

### Automatic checks after 0.3.1

On a library with one arithmetic contract, [automatic mode](cli.md#automatic-checks)
added 143 ms of CPU to an unchanged `cargo check` and 135 ms after changing
one literal. Plain Cargo can skip an unchanged target. The wrapper must
run the extra metadata check and issue a fresh judgment. Adding a call
to the clock failed the check and removing it restored the pass.

Eight alternating blocks used the same logical CPU, one Cargo job and
warm caches. The one-minute load was 8.5. Values are median process-tree
CPU milliseconds with the observed range of paired differences.

| Input | Plain | Comparison | Added CPU ms [range] |
|---|---:|---:|---:|
| Unchanged against itself | 27 | 26 | 0 [−2, +1] |
| Unchanged with automatic checks | 27 | 169 | +143 [140, 147] |
| Edit against itself | 38 | 37.5 | −0.5 [−2, +5] |
| Edit with automatic checks | 38 | 172 | +134.5 [131, 140] |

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

The full study takes about 17 minutes and needs Linux, `taskset`, `valgrind`, and the [pinned toolchain](cli.md#requirements). Set `BLOODLUST_PIN_HOME` if the toolchain is in its own rustup home.

`--quick` checks the workers with short runs and skips instruction counts and build measurements. To measure one part, use `--only runtime`, `--only steps`, `--only storage` or `--only builds`. The steps and storage parts need `valgrind`.

The output directory receives `environment.json` and the tables in `summary.md`. Each part writes its own samples and statistics, for example `steps.jsonl` and `steps-summary.json`.
