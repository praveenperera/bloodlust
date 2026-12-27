# Performance

What a contract costs at run time and at build time, measured on one machine on December 26, 2026.

- **A guard costs about 12 ns per call, and two nested guards about 23 ns.** On a function that takes 2 µs, that is too small to separate from noise. On a function that only copies a few hundred bytes, it is 2.5 times the original time.
- **A guard can also move the code behind it.** In the ordinary release build, a hot loop in the same function as its guard ran 48% slower in two of three guarded programs. The loop had landed on a slow address. The same loop is just as slow there without a guard.
- **The `Counting` wrapper costs about 1.7 ns per allocation when nothing is measured,** and about 3 ns with four threads. On a program that does little except allocate, that is 14% and 25%. On the frame workload it is not measurable.
- **`effects()` alone costs nothing at run time.** It adds no guard.
- **The scoped protocol of `linear::run` adds no cost.**
- **A clean build takes about 5 CPU seconds longer in dev and 7 in release,** mostly for the dependencies of the macro. After an edit, the difference is 0.01 to 0.04 CPU seconds.
- **A `cargo bloodlust check` from scratch costs about as much as a clean build with the same compiler.** The difference was too small to measure with five pairs. The intervals still allow up to about a fifth more CPU time. Since 0.1.2, later checks [reuse dependencies](cli.md#dependency-cache), which these measurements do not cover.

## Method

Every comparison uses two programs from the same source and release profile, with the same `mimalloc`. They differ only in their contracts and in the `Counting` wrapper.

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

## Environment

| Part | Value |
|---|---|
| Processor | AMD Ryzen 9 9950X, 16 cores with 2 threads each |
| Frequency | `powersave` governor, boost on |
| Memory | 59 GiB |
| System | Linux 7.0.0-44-generic |
| Load average | 14 to 44 in the runtime part, 17 to 63 in the build part |
| Stable compiler | `rustc 1.101.0`, commit `4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25`, LLVM 23.1.8 |
| Pinned compiler | `rustc 1.102.0-nightly`, commit `ac8310ba643a3796cbe77d2e06944d7c8513999f`, LLVM 23.1.5 |
| Allocator | `mimalloc` 0.1 in every program, inside `Counting` where the program has a wrapper |
| Flags | Release profile. `-Cllvm-args=-align-all-functions=6` except where a table says otherwise |
| Source | `381e8c90205d30da45eaa8e86a85615413d4284a`, nothing uncommitted |

| Lockfile | SHA-256 |
|---|---|
| `Cargo.lock` | `10a703d10128ce00aa43f6fdf56f11b346461d1b535468d34db80db0242e5d43` |
| `checker/Cargo.lock` | `a7f85a0129f08d2f0eef3142b108101ca0a8dc393881ba086d9070038d2fdf73` |
| `fixtures/Cargo.lock` | `057c8bee6111b50fd0ef1c21d6cc6cba0e1955bfca40f486cd6bb9e14435ff30` |
| `measure/Cargo.lock` | `3829a625300e5577b71b4ed819305febf0595d1bbc2df811292dd781f78a67da` |

## Limits

- One machine and one processor model. The slow loop addresses can differ on another processor.
- The machine was shared and busy. The intervals show the remaining noise, and small differences can be hidden in it.
- The plain programs cannot count their allocations. Their results are checked by content only.
- Five pairs are few for builds, so their intervals are rough.
- Up to four threads were measured, each with its own data.

## Run it again

```sh
cargo run --manifest-path measure/Cargo.toml --release --locked -- --out target/measure
```

The full study takes about 12 minutes and needs Linux, `taskset`, and the [pinned toolchain](cli.md#requirements). Set `BLOODLUST_PIN_HOME` if the toolchain is in its own rustup home.

`--quick` runs every program once in a few seconds. It shows that everything works and measures nothing. `--only runtime` and `--only builds` run one half.

The output directory receives `environment.json`, every process in `runtime.jsonl` and `builds.jsonl`, the statistics in `runtime-summary.json` and `builds-summary.json`, and the tables in `summary.md`.
