//! Generates small programs whose functions use the stack in many ways

use std::fmt::Write;

/// Functions per program, all of them entries
pub const FUNCTIONS: usize = 40;

/// Assembly functions per program that combine numbers of several paths, all of them entries
pub const JOINS: usize = 20;

/// Random numbers that are the same in every run
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mixed = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);

        mixed ^ mixed >> 31
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn pick<'a, T: ?Sized>(&mut self, all: &[&'a T]) -> &'a T {
        all[self.below(all.len() as u64) as usize]
    }
}

/// Writes a program where each function only calls functions with a smaller number
///
/// The compiler does not change the assembly, so that part has a seed of its own
pub fn program(seed: u64, joins: u64) -> String {
    let mut random = Random(seed);
    let mut text = String::from(
        "#![allow(warnings)]
use std::{arch::naked_asm, hint::black_box, mem::MaybeUninit, num::NonZero};

#[repr(align(64))] struct Wide<T>(T);
#[repr(align(512))] struct Page<T>(T);
#[derive(Clone, Copy)] struct Large { words: [u64; 9], tag: u8 }
#[derive(Clone, Copy)] enum Shape { Point, Line(u64), Box(u64, u32), Text([u8; 5]), Many(u8), Last }
trait Act { fn act(&self, n: u64) -> u64; }
#[unsafe(naked)] extern \"C\" fn d0() { naked_asm!(\"mov byte ptr [rsp - 200], 1\", \"ret\") }
#[unsafe(naked)] extern \"C\" fn d1() { naked_asm!(\"mov byte ptr [rsp - 400], 1\", \"ret\") }
#[unsafe(naked)] extern \"C\" fn d2() { naked_asm!(\"mov byte ptr [rsp - 600], 1\", \"ret\") }
#[unsafe(naked)] extern \"C\" fn d3() { naked_asm!(\"mov byte ptr [rsp - 800], 1\", \"ret\") }
static DEPTHS: [extern \"C\" fn(); 4] = [d0, d1, d2, d3];

",
    );
    for number in 0..FUNCTIONS {
        function(&mut text, &mut random, number);
    }
    let mut random = Random(joins);
    for number in 0..JOINS {
        join(&mut text, &mut random, number);
    }
    text.push_str("fn main() {\n    measure::all(&[\n");
    for number in 0..FUNCTIONS {
        writeln!(
            text,
            "        (\"f{number}\", f{number} as measure::Entry),"
        )
        .unwrap();
    }
    text.push_str("    ], &[0, 1, 3, 6, 100, u64::MAX]);\n    measure::all(&[\n");
    for number in 0..JOINS {
        writeln!(
            text,
            "        (\"j{number}\", j{number} as measure::Entry),"
        )
        .unwrap();
    }
    text.push_str("    ], &std::array::from_fn::<u64, 32, _>(|n| n as u64));\n}\n");

    text
}

/// Places of the numbers that `join` follows, all of them always below four
const PLACES: [&str; 4] = ["rax", "rcx", "rsi", "qword ptr [rsp - 16]"];

/// Writes a function whose numbers depend on each other in another way on each path
///
/// It tests some of them and then selects a function by any of them. A reader that takes two
/// numbers for the same one misses that function
fn join(text: &mut String, random: &mut Random, number: usize) {
    let mut lines = PLACES
        .iter()
        .map(|place| format!("mov {place}, {}", random.below(4)))
        .collect::<Vec<_>>();
    let is_loop = random.below(3) == 0;
    if is_loop {
        lines.extend(["mov r10d, 3".to_owned(), "5:".to_owned()]);
    }
    for _ in 0..=random.below(3) {
        lines.extend([
            format!("test edi, {}", 1 << random.below(5)),
            "jne 2f".to_owned(),
        ]);
        numbers(&mut lines, random);
        lines.extend(["jmp 3f".to_owned(), "2:".to_owned()]);
        numbers(&mut lines, random);
        lines.extend(["jmp 3f".to_owned(), "3:".to_owned()]);
    }
    if is_loop {
        lines.extend(["dec r10d", "cmp r10d, 0", "jne 5b"].map(str::to_owned));
    }
    for _ in 0..=random.below(2) {
        let (tested, limit) = (random.pick(&PLACES), random.below(4));
        let jump = random.pick(&["je", "jne", "ja", "jae", "jb", "jbe"]);
        lines.extend([format!("cmp {tested}, {limit}"), format!("{jump} 4f")]);
    }
    lines.extend([
        format!("mov rdx, {}", random.pick(&PLACES)),
        "lea r8, [rip + {table}]".to_owned(),
        "sub rsp, 24".to_owned(),
        "call [r8 + rdx*8]".to_owned(),
        "add rsp, 24".to_owned(),
        "4:".to_owned(),
        "mov eax, 1".to_owned(),
        "ret".to_owned(),
    ]);
    let lines = lines.join("\", \"");
    writeln!(
        text,
        "#[unsafe(naked)]\nextern \"C\" fn a{number}(_: u64) -> u64 {{ naked_asm!(\"{lines}\", table = sym DEPTHS) }}\n#[entry]\n#[inline(never)]\nfn j{number}(n: u64) -> u64 {{ a{number}(n) }}\n"
    )
    .unwrap();
}

/// Changes two of the numbers on one path
fn numbers(lines: &mut Vec<String>, random: &mut Random) {
    let first = random.below(4) as usize;
    let second = (first + 1 + random.below(3) as usize) % 4;
    let (first, second) = (PLACES[first], PLACES[second]);
    let (one, two) = (random.below(4), random.below(4));
    let bit = random.below(5);
    let (left, right) = match random.below(5) {
        // two choices from one set that are never the same
        0 | 1 => {
            lines.extend([
                format!("mov r8d, {one}"),
                format!("mov r9d, {two}"),
                format!("mov edx, {one}"),
                format!("test edi, {}", 1 << bit),
                "cmove r8d, r9d".to_owned(),
                "cmovne edx, r9d".to_owned(),
            ]);
            ("r8", "rdx")
        }
        // one number that the caller chooses
        2 => {
            lines.extend([
                "mov r8d, edi".to_owned(),
                format!("shr r8d, {bit}"),
                format!("and r8d, {}", random.pick(&["1", "3"])),
            ]);
            ("r8", "r8")
        }
        // two numbers in the code
        3 => {
            lines.extend([format!("mov r8d, {one}"), format!("mov r9d, {two}")]);
            ("r8", "r9")
        }
        // the numbers of an earlier step, exchanged
        _ => {
            lines.extend([format!("mov r8, {second}"), format!("mov r9, {first}")]);
            ("r8", "r9")
        }
    };
    lines.extend([
        format!("mov {first}, {left}"),
        format!("mov {second}, {right}"),
    ]);
}

fn function(text: &mut String, random: &mut Random, number: usize) {
    let inline = random.pick(&["#[inline(never)]", "#[inline(never)]", "", "#[cold]"]);
    writeln!(
        text,
        "#[entry]\n{inline}\nfn f{number}(n: u64) -> u64 {{\n    let mut x = n;"
    )
    .unwrap();
    for part in 0..=random.below(3) {
        statement(text, random, number, part);
    }
    // some calls stay at the end, where they can become jumps
    let last = call(random, number, "x");
    writeln!(text, "    {last}\n}}\n").unwrap();
}

/// Calls an earlier function, or calculates something when there is none
fn call(random: &mut Random, number: usize, argument: &str) -> String {
    if number == 0 || random.below(4) == 0 {
        let factor = random.below(1000) * 2 + 1;
        return format!("({argument}).wrapping_mul({factor}).rotate_left(7)");
    }
    // near functions give deep paths
    let near = random.below(number.min(8) as u64) as usize + 1;

    format!("{}({argument})", callee(number - near))
}

/// Each fifth function can call through a pointer that is not known. Nobody calls it, because
/// otherwise most functions would have no bound to compare
fn is_open(number: usize) -> bool {
    number % 5 == 4
}

fn callee(number: usize) -> String {
    format!("f{}", if is_open(number) { number - 1 } else { number })
}

fn statement(text: &mut String, random: &mut Random, number: usize, part: u64) {
    let size = random.below(40) + 2;
    let one = call(random, number, "x ^ 1");
    let two = call(random, number, "x >> 3");
    let three = call(random, number, "i");
    let name = |random: &mut Random| {
        if number == 0 {
            "u64::reverse_bits".to_owned()
        } else {
            callee(random.below(number as u64) as usize)
        }
    };
    let kinds = if is_open(number) { 19 } else { 17 };
    let line = match random.below(kinds) {
        // storage in the frame, read at a known and at a calculated position
        0 => format!(
            "let mut a = [x; {size}]; black_box(&mut a); a[(n % {size}) as usize] ^= {one}; x ^= a[(x % {size}) as usize];"
        ),
        1 => format!("let a = [x as u8; {size}]; x = x.wrapping_add(u64::from(black_box(&a)[1]));"),
        2 => {
            format!("let a = Wide([x as u32; {size}]); x ^= u64::from(black_box(&a).0[0]) ^ {one};")
        }
        3 => format!("let a = Page([x as u8; {size}]); black_box(&a); x ^= {one};"),
        4 => {
            let words = random.below(2500) + 100;
            format!(
                "let mut a = [MaybeUninit::<u64>::uninit(); {words}]; a[(x % {words}) as usize].write(x); black_box(&a); x ^= {one};"
            )
        }
        // choices, with and without a table
        5 => format!(
            "x ^= match x % 9 {{ 0 => {one}, 1 => {two}, 2 => x.wrapping_add(9), 3 => x % 11 * 7, 4 => {}, 5 => x ^ 5, 6 => 77, 7 => x / 3, _ => 1 }};",
            call(random, number, "n")
        ),
        6 => format!("if x & 4 != 0 {{ x ^= {one}; }} else {{ x = {two}; }}"),
        7 => {
            let targets = [name(random), name(random), name(random), name(random)].join(", ");
            format!(
                "static T{part}: [fn(u64) -> u64; 4] = [{targets}]; x ^= T{part}[(x & 3) as usize](n);"
            )
        }
        17 => format!(
            "let t: [fn(u64) -> u64; 2] = [{}, {}]; x ^= t[(x & 1) as usize](n);",
            name(random),
            name(random)
        ),
        9 => format!(
            "let s = black_box([Shape::Point, Shape::Line(x), Shape::Box(x, 3), Shape::Text([x as u8; 5]), Shape::Many(9), Shape::Last]); for s in s {{ x ^= match s {{ Shape::Point => {one}, Shape::Line(i) => {three}, Shape::Box(a, b) => a / u64::from(b | 1), Shape::Text(t) => u64::from(t[2]), Shape::Many(a) => u64::from(a) ^ 3, Shape::Last => 4 }}; }}"
        ),
        // loops
        10 => format!("for i in 0..n % 5 {{ x ^= {three}; }}"),
        11 => format!(
            "let mut a = [0u64; {size}]; for (i, a) in a.iter_mut().enumerate() {{ *a = x ^ i as u64; }} x ^= black_box(&a).iter().fold(0, |s, a| s ^ a.rotate_left(3)); x ^= {one};"
        ),
        12 => format!(
            "let mut a = [n as f32; {size}]; for i in 0..{size} {{ a[i] = a[i] * 0.5 + i as f32; }} x ^= u64::from(black_box(&a).iter().sum::<f32>().to_bits()) ^ {one};"
        ),
        // values that only fit in memory, and addresses that are kept in memory
        13 => format!(
            "let mut a = Large {{ words: [x; 9], tag: 3 }}; let b = black_box(a); a.words[(x % 9) as usize] = b.words[1] ^ {one}; x ^= black_box(a).words[(n % 9) as usize] ^ u64::from(b.tag);"
        ),
        14 => format!(
            "let a = [x, 2, 3]; let b = [n; 5]; let r: [&[u64]; 3] = [&a, &b, &a[1..]]; let r = black_box(r); for s in r {{ x ^= s.iter().copied().max().unwrap_or(0); }} x ^= {one};"
        ),
        18 => format!(
            "struct A{part}(u64); impl Act for A{part} {{ #[inline(never)] fn act(&self, i: u64) -> u64 {{ self.0 ^ {three} }} }} let a = A{part}(x); let d: &dyn Act = &a; x ^= d.act(n);"
        ),
        // the loader decides this address, and the file only has the distance to others
        16 => {
            let limit = 1u64
                << random
                    .pick(&["12", "20", "32", "44"])
                    .parse::<u32>()
                    .unwrap();
            format!(
                "static M{part}: u8 = 1; if (&raw const M{part}) as u64 > {limit} {{ x ^= {one}; }} else {{ x = {two}; }}"
            )
        }
        8 => format!(
            "let wide = u128::from(x).wrapping_mul(u128::from(n | 1)); x = (wide >> 64) as u64 ^ (wide as u64 % {size}); x ^= {one};"
        ),
        _ => format!(
            "#[inline(never)] fn many{part}(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64, i: u64) -> [u64; 4] {{ [a ^ b ^ c, d ^ e, f ^ g ^ h, {three}] }} let a = many{part}(x, n, 1, 2, x >> 5, 4, 5, n >> 7, {one}); x ^= a[(x & 3) as usize];"
        ),
    };
    writeln!(text, "    {line}").unwrap();
}

/// Functions per program of [`risky`], all of them entries
pub const RISKY: usize = 41;

/// Writes a program whose functions panic for some numbers, or for none
///
/// Each one checks something about numbers whose limits the compiler sometimes knows. `main` runs one
/// of them by its name and prints a line for each panic
pub fn risky(seed: u64) -> String {
    let mut random = Random(seed ^ 0x5157);
    let mut text = String::from(
        "#![allow(warnings)]
use std::{cell::RefCell, hint::black_box, panic::{self, AssertUnwindSafe}};

static WORDS: [u64; 11] = [3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5];
static TEXT: &str = \"a\\u{e4}b\\u{f6}c\";
struct Check(u64, u64);
impl Drop for Check { fn drop(&mut self) { if self.0 == self.1 { panic!(\"dropped\") } } }
trait Act { fn act(&self, n: u64) -> u64; }
unsafe extern \"C\" { fn prctl(option: i32, value: u64) -> i32; }

",
    );
    for number in 0..RISKY - 1 {
        let inline = random.pick(&["#[inline(never)]", "#[inline(never)]", "", "#[cold]"]);
        writeln!(
            text,
            "#[entry]\n{inline}\nfn f{number}(n: u64) -> u64 {{\n    let mut x = n;"
        )
        .unwrap();
        for part in 0..=random.below(2) {
            let line = risk(&mut random, number, part);
            writeln!(text, "    {line}").unwrap();
        }
        text.push_str("    x\n}\n\n");
    }
    // keep the same random statements and add a tail call after an unknown pointer
    writeln!(
        text,
        "#[inline(never)] fn check(n: u64) -> u64 {{
    if n == {} {{ panic!(\"after pointer\") }}
    black_box(n)
}}
static mut TARGET: fn(u64) -> u64 = u64::swap_bytes;
#[entry] #[inline(never)] fn f{}(n: u64) -> u64 {{
    // SAFETY: only the main thread sets and calls the pointer
    check(unsafe {{ TARGET(n) }})
}}",
        random.below(70),
        RISKY - 1
    )
    .unwrap();
    let names = (0..RISKY)
        .map(|number| format!("(\"f{number}\", f{number})"))
        .collect::<Vec<_>>();
    writeln!(
        text,
        "fn main() {{
    let functions: [(&str, fn(u64) -> u64); {RISKY}] = [{}];
    // SAFETY: no other thread uses the pointer
    unsafe {{ TARGET = black_box(std::convert::identity) }};
    let name = std::env::args().nth(1).unwrap();
    let (_, function) = functions.iter().find(|(known, _)| *known == name).unwrap();
    unsafe {{ prctl(4, 0) }};
    panic::set_hook(Box::new(|info| println!(\"panic {{}}\", info.location().unwrap())));
    for n in (0..70).chain([100, 127, 128, 255, 256, 1000, 1 << 31, 1 << 32, 1 << 63, u64::MAX - 1, u64::MAX]) {{
        println!(\"call\");
        let _ = panic::catch_unwind(AssertUnwindSafe(|| black_box(function)(n)));
    }}
    println!(\"done\");
}}",
        names.join(", ")
    )
    .unwrap();

    text
}

/// Writes one statement that can panic, depending on the random numbers in it
fn risk(random: &mut Random, number: usize, part: u64) -> String {
    let small = random.below(13) + 1;
    let limit = random.below(13) + 1;
    let any = random.below(70);
    let value = random.pick(&["x", "n", "(x ^ n)", "(x >> 3)", "black_box(x)"]);
    let earlier = if number == 0 {
        "u64::reverse_bits".to_owned()
    } else {
        format!("f{}", random.below(number as u64))
    };
    let statement = match random.below(30) {
        // positions in arrays and slices
        0 => format!("x ^= WORDS[({value} % {small}) as usize];"),
        1 => format!("x ^= black_box(&WORDS[..])[({value} % {small}) as usize];"),
        2 => format!("if {value} < {limit} {{ x ^= WORDS[({value}) as usize]; }}"),
        3 => format!("x ^= WORDS.get(({value} % {small}) as usize).copied().unwrap_or({any});"),
        4 => format!(
            "x ^= WORDS[({value} % {limit}) as usize..].iter().take({small}).sum::<u64>();"
        ),
        5 => format!(
            "let a = ({value} % {limit}) as usize; let b = a + ({value} % 3) as usize; if b < 12 {{ x ^= WORDS[a..b].len() as u64; }}"
        ),
        // arithmetic
        6 => format!("x = {any} / ({value} % {limit} + {});", random.below(2)),
        7 => format!("x = ({value} % {small}).strict_sub({value} % {limit});"),
        8 => format!("x = ({value} & 0xff).strict_mul({any});"),
        9 => format!("x = u64::from(u8::try_from({value} % {}).unwrap());", any * 8 + 1),
        10 => format!("x = {value}.checked_sub({any}).map_or({any}, |x| x / 3);"),
        11 => format!("x = 1u64.strict_shl(({value} % {}) as u32);", any + 1),
        // options and results
        12 => format!("x = {value}.checked_add({any}).expect(\"room\");"),
        13 => format!("x ^= WORDS.iter().position(|w| *w == {value} % {limit}).unwrap() as u64;"),
        14 => "x ^= WORDS.iter().max().copied().unwrap_or_else(|| panic!(\"no {n}\"));".to_owned(),
        15 => format!("x ^= \"{any}\".parse::<u64>().unwrap() ^ {value};"),
        // text
        16 => format!("x ^= TEXT[({value} % {limit}) as usize..].len() as u64;"),
        17 => format!(
            "x ^= TEXT.get(({value} % {limit}) as usize..).map_or(0, |t| t.chars().count() as u64);"
        ),
        // choices
        18 => format!("match {value} % {small} {{ 0 => x ^= 1, 5 => unreachable!(), 7 => x += {any} % 2, _ => {{}} }}"),
        19 => format!("assert!({value} % {small} != {limit}, \"{{x}}\");"),
        20 => format!("if {value} == {any} {{ panic::panic_any(x) }}"),
        // code that runs somewhere else
        21 => format!("let check = Check({value} % {small}, {limit}); x ^= black_box(&check).1;"),
        22 => format!(
            "#[inline(never)] fn run{part}(n: u64, f: impl Fn(u64) -> u64) -> u64 {{ f(n) ^ 1 }} x = run{part}({value}, |n| WORDS[(n % {small}) as usize]);"
        ),
        23 => format!(
            "#[inline(never)] extern \"C\" fn c{part}(n: u64) -> u64 {{ {any} / (n % {limit} + 1) }} x ^= c{part}({value});"
        ),
        24 => format!("x ^= panic::catch_unwind(|| 60 / (n % {limit})).unwrap_or(3);"),
        25 => format!(
            "static T{part}: [fn(u64) -> u64; 3] = [{earlier}, u64::count_zeros_or, {earlier}]; x ^= T{part}[({value} % 3) as usize](n);"
        )
        .replace("u64::count_zeros_or", "u64::swap_bytes"),
        26 => format!(
            "struct A{part}(u64); impl Act for A{part} {{ #[inline(never)] fn act(&self, i: u64) -> u64 {{ self.0 / (i % {limit}) }} }} let a: &dyn Act = &A{part}(x); x ^= a.act(n | {});",
            random.below(2)
        ),
        27 => format!(
            "#[inline(never)] fn down{part}(n: u64) -> u64 {{ if n == {any} {{ 0 }} else if n == 0 {{ WORDS[{small}] }} else {{ black_box(down{part}(n - 1)) ^ n }} }} x ^= down{part}({value} % 64);"
        )
        .replace("WORDS[12]", "WORDS[n as usize + 12]")
        .replace("WORDS[13]", "WORDS[n as usize + 13]")
        .replace("WORDS[11]", "WORDS[n as usize + 11]"),
        // borrows and copies
        28 => format!(
            "let c = RefCell::new(x); let held = ({value} % {small} == {limit}).then(|| c.borrow_mut()); x ^= *black_box(&c).borrow(); drop(held);"
        ),
        _ => format!(
            "let mut a = [n; 16]; a[..({value} % 17) as usize].copy_from_slice(&[x; 17][..({value} % 17) as usize]); a.sort_unstable(); x ^= black_box(&a)[({value} % {}) as usize];",
            random.below(2) + 16
        ),
    };
    if random.below(4) == 0 {
        format!("{statement} x ^= {earlier}({value});")
    } else {
        statement
    }
}
