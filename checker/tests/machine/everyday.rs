//! Small functions as they stand in ordinary programs, to see how many of them have no panic
//!
//! `main` runs the function with the given name on inputs that find a panic when there is one

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    env,
    fmt::Write,
    hint::black_box,
    net::Ipv4Addr,
    num::NonZeroU32,
    panic,
    sync::Mutex,
    time::Duration,
};

// slices and iterators

#[entry]
fn total(values: &[u32]) -> u64 {
    values.iter().map(|&value| u64::from(value)).sum()
}

#[entry]
fn largest(values: &[u32]) -> Option<u32> {
    values.iter().copied().max()
}

#[entry]
fn average(values: &[u32]) -> Option<u64> {
    let count = values.len() as u64;
    (count > 0).then(|| values.iter().copied().map(u64::from).sum::<u64>() / count)
}

#[entry]
fn find_sorted(values: &[u32], wanted: u32) -> Option<usize> {
    values.binary_search(&wanted).ok()
}

#[entry]
fn is_sorted_by_hand(values: &[u32]) -> bool {
    values.windows(2).all(|pair| pair[0] <= pair[1])
}

#[entry]
fn words_of_bytes(bytes: &[u8]) -> u32 {
    bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
        .fold(0, u32::wrapping_add)
}

#[entry]
fn until_zero(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|&byte| byte == 0);
    &bytes[..end.unwrap_or(bytes.len())]
}

#[entry]
fn copy_what_fits(to: &mut [u8], from: &[u8]) -> usize {
    let count = to.len().min(from.len());
    to[..count].copy_from_slice(&from[..count]);
    count
}

#[entry]
fn turn_around(values: &mut [u32]) {
    values.reverse();
}

#[entry]
fn best_position(values: &[u32; 16]) -> usize {
    let best = values.iter().enumerate().max_by_key(|(_, value)| **value);
    best.map_or(0, |(position, _)| position)
}

#[entry]
fn header(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?))
}

#[entry]
fn header_by_index(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[entry]
fn exchange(values: &mut [u32], first: usize, second: usize) {
    values.swap(first, second);
}

// text

#[entry]
fn first_word(text: &str) -> Option<&str> {
    text.split_whitespace().next()
}

#[entry]
fn setting(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.trim()))
}

#[entry]
fn number(text: &str) -> Option<u32> {
    text.trim().parse().ok()
}

#[entry]
fn hexadecimal(text: &str) -> Option<u32> {
    text.chars().try_fold(0_u32, |value, digit| {
        value.checked_mul(16)?.checked_add(digit.to_digit(16)?)
    })
}

#[entry]
fn sum_of_fields(line: &str) -> u64 {
    line.split(',')
        .filter_map(|field| field.parse::<u32>().ok())
        .map(u64::from)
        .sum()
}

#[entry]
fn address(text: &str) -> Option<Ipv4Addr> {
    text.parse().ok()
}

#[entry]
fn is_palindrome(text: &str) -> bool {
    text.chars().eq(text.chars().rev())
}

#[entry]
fn valid_text(bytes: &[u8]) -> Option<usize> {
    str::from_utf8(bytes).ok().map(|text| text.chars().count())
}

#[entry]
fn shorten(text: &str, limit: usize) -> &str {
    &text[..limit.min(text.len())]
}

// numbers

#[entry]
fn common_divisor(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

#[entry]
fn checksum(bytes: &[u8]) -> u32 {
    static TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut index = 0;
        while index < 256 {
            table[index] = (index as u32).wrapping_mul(0x9e37_79b1);
            index += 1;
        }
        table
    };
    bytes.iter().fold(0, |sum, &byte| {
        TABLE[((sum ^ u32::from(byte)) & 0xff) as usize] ^ (sum >> 8)
    })
}

#[entry]
fn percent(value: i32) -> i32 {
    value.clamp(0, 100)
}

#[entry]
fn limited(value: i32, low: i32, high: i32) -> i32 {
    value.clamp(low, high)
}

#[entry]
fn pages(bytes: u32, page: NonZeroU32) -> u32 {
    bytes / page
}

#[entry]
fn share(part: u64, whole: u64) -> u64 {
    part * 100 / whole
}

#[entry]
fn product(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut result = [[0.0; 4]; 4];
    for row in 0..4 {
        for column in 0..4 {
            for inner in 0..4 {
                result[row][column] += a[row][inner] * b[inner][column];
            }
        }
    }
    result
}

#[entry]
fn deadline(start: Duration, milliseconds: u64) -> Option<Duration> {
    start.checked_add(Duration::from_millis(milliseconds))
}

#[entry]
fn direction(x: f64, y: f64) -> f64 {
    y.atan2(x).to_degrees()
}

#[entry]
fn what_is_left(amount: f64, rate: f64, time: f64) -> f64 {
    amount * (-rate * time).exp()
}

// collections

struct Ring {
    items: [u32; 8],
    next: usize,
}

#[entry]
fn remember(ring: &mut Ring, item: u32) {
    ring.items[ring.next % 8] = item;
    ring.next = ring.next.wrapping_add(1);
}

#[entry]
fn remember_by_index(ring: &mut Ring, item: u32) {
    ring.items[ring.next] = item;
    ring.next = (ring.next + 1) % 8;
}

#[entry]
fn push_with_room(values: &mut Vec<u32>, value: u32) -> bool {
    let has_room = values.len() < values.capacity();
    if has_room {
        values.push(value);
    }
    has_room
}

#[entry]
fn append(values: &mut Vec<u32>, more: &[u32]) -> bool {
    let has_room = values.try_reserve(more.len()).is_ok();
    if has_room {
        values.extend_from_slice(more);
    }
    has_room
}

#[entry]
fn take_last(values: &mut Vec<u32>) -> Option<u32> {
    values.pop()
}

#[entry]
fn drop_small(values: &mut Vec<u32>, limit: u32) {
    values.retain(|&value| value >= limit);
}

#[entry]
fn sort_in_place(values: &mut [u32]) {
    values.sort_unstable();
}

#[entry]
fn sort_and_keep_order(values: &mut [u32]) {
    values.sort_by_key(|value| value / 2);
}

#[entry]
fn stock(items: &HashMap<u32, u32>, item: u32) -> u32 {
    items.get(&item).copied().unwrap_or(0)
}

#[entry]
fn price(items: &BTreeMap<u32, u32>, item: u32) -> Option<u32> {
    items.get(&item).copied()
}

// formatting and shared state

struct Line {
    bytes: [u8; 32],
    used: usize,
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let free = self.bytes.get_mut(self.used..).ok_or(std::fmt::Error)?;
        let place = free.get_mut(..text.len()).ok_or(std::fmt::Error)?;
        place.copy_from_slice(text.as_bytes());
        self.used += text.len();
        Ok(())
    }
}

#[entry]
fn show(line: &mut Line, count: u32) -> bool {
    write!(line, "{count} items").is_ok()
}

#[entry]
fn label(count: u32) -> String {
    format!("item-{count}")
}

#[entry]
fn count_up(counter: &RefCell<u32>) -> u32 {
    let mut counter = counter.borrow_mut();
    *counter = counter.wrapping_add(1);
    *counter
}

#[entry]
fn add_shared(counter: &Mutex<u32>, more: u32) -> Option<u32> {
    let mut counter = counter.lock().ok()?;
    *counter = counter.wrapping_add(more);
    Some(*counter)
}

/// Lists each function with calls that find its panic, when it has one
const RUNS: [(&str, fn()); 46] = [
    ("total", || for_slices(|values| total(values))),
    ("largest", || {
        for_slices(|values| u64::from(largest(values).unwrap_or(0)))
    }),
    ("average", || {
        for_slices(|values| average(values).unwrap_or(0))
    }),
    ("find_sorted", || {
        for_slices(|values| find_sorted(values, 3).unwrap_or(0) as u64)
    }),
    ("is_sorted_by_hand", || {
        for_slices(|values| u64::from(is_sorted_by_hand(values)))
    }),
    ("words_of_bytes", || {
        for_texts(|text| u64::from(words_of_bytes(text.as_bytes())))
    }),
    ("until_zero", || {
        for_texts(|text| until_zero(text.as_bytes()).len() as u64)
    }),
    ("copy_what_fits", || {
        for_texts(|text| copy_what_fits(&mut [0; 4], text.as_bytes()) as u64)
    }),
    ("turn_around", || {
        for_slices(|values| {
            turn_around(values);
            0
        })
    }),
    ("best_position", || {
        black_box(best_position(black_box(&[3; 16])));
    }),
    ("header", || {
        for_texts(|text| u64::from(header(text.as_bytes()).unwrap_or(0)))
    }),
    ("header_by_index", || {
        for_texts(|text| u64::from(header_by_index(text.as_bytes())))
    }),
    ("exchange", || {
        for_slices(|values| {
            exchange(values, 0, 1);
            0
        })
    }),
    ("first_word", || {
        for_texts(|text| first_word(text).map_or(0, str::len) as u64)
    }),
    ("setting", || {
        for_texts(|text| setting(text).map_or(0, |(key, _)| key.len()) as u64)
    }),
    ("number", || {
        for_texts(|text| u64::from(number(text).unwrap_or(0)))
    }),
    ("hexadecimal", || {
        for_texts(|text| u64::from(hexadecimal(text).unwrap_or(0)))
    }),
    ("sum_of_fields", || for_texts(sum_of_fields)),
    ("address", || {
        for_texts(|text| u64::from(address(text).is_some()))
    }),
    ("is_palindrome", || {
        for_texts(|text| u64::from(is_palindrome(text)))
    }),
    ("valid_text", || {
        for_texts(|text| valid_text(text.as_bytes()).unwrap_or(0) as u64)
    }),
    ("shorten", || {
        for_texts(|text| shorten(text, 1).len() as u64)
    }),
    ("common_divisor", || {
        for_numbers(|a, b| common_divisor(a, b))
    }),
    ("checksum", || {
        for_texts(|text| u64::from(checksum(text.as_bytes())))
    }),
    ("percent", || for_numbers(|a, _| percent(a as i32) as u64)),
    ("limited", || {
        for_numbers(|a, b| limited(3, a as i32, b as i32) as u64)
    }),
    ("pages", || {
        for_numbers(|a, b| u64::from(pages(a as u32, NonZeroU32::new(b as u32 | 1).unwrap())))
    }),
    ("share", || for_numbers(share)),
    ("product", || {
        black_box(product(black_box(&[[1.5; 4]; 4]), &[[2.5; 4]; 4]));
    }),
    ("deadline", || {
        for_numbers(|a, b| deadline(Duration::from_nanos(a), b).map_or(0, |end| end.as_secs()))
    }),
    ("direction", || {
        for_numbers(|a, b| direction(a as f64, b as f64) as u64)
    }),
    ("what_is_left", || {
        for_numbers(|a, b| what_is_left(1.0, a as f64, b as f64) as u64)
    }),
    ("remember", || {
        for_numbers(|a, b| {
            let mut ring = Ring {
                items: [0; 8],
                next: a as usize,
            };
            remember(&mut ring, b as u32);
            ring.next as u64
        })
    }),
    ("remember_by_index", || {
        let mut ring = Ring {
            items: [0; 8],
            next: 0,
        };
        for item in 0..20 {
            remember_by_index(&mut ring, item);
        }
    }),
    ("push_with_room", || {
        let mut values = Vec::with_capacity(4);
        while push_with_room(&mut values, 3) {}
    }),
    ("append", || {
        for_slices(|values| {
            let mut all = vec![1];
            append(&mut all, values);
            all.len() as u64
        })
    }),
    ("take_last", || {
        for_slices(|values| u64::from(take_last(&mut values.to_vec()).unwrap_or(0)))
    }),
    ("drop_small", || {
        for_slices(|values| {
            let mut values = values.to_vec();
            drop_small(&mut values, 3);
            values.len() as u64
        })
    }),
    ("sort_in_place", || {
        for_slices(|values| {
            sort_in_place(values);
            0
        })
    }),
    ("sort_and_keep_order", || {
        for_slices(|values| {
            sort_and_keep_order(values);
            0
        })
    }),
    ("stock", || {
        let items = HashMap::from([(1, 2), (3, 4)]);
        for item in 0..5 {
            black_box(stock(&items, item));
        }
    }),
    ("price", || {
        let items = (0..100).map(|item| (item, item)).collect();
        for item in 90..110 {
            black_box(price(&items, item));
        }
    }),
    ("show", || {
        let mut line = Line {
            bytes: [0; 32],
            used: 0,
        };
        while show(&mut line, 12345) {}
    }),
    ("label", || {
        black_box(label(black_box(7)));
    }),
    ("count_up", || {
        let counter = RefCell::new(1);
        let held = black_box(&counter).borrow();
        count_up(&counter);
        drop(held);
    }),
    ("add_shared", || {
        black_box(add_shared(black_box(&Mutex::new(1)), 3));
    }),
];

fn for_slices(run: impl Fn(&mut [u32]) -> u64) {
    for size in [0, 1, 2, 3, 20, 50, 1000] {
        let mut values = (0..size).map(|n: u32| n.wrapping_mul(0x9e37_79b1) >> 7);
        let mut values = values.by_ref().collect::<Vec<_>>();
        black_box(run(black_box(&mut values)));
        values.fill(u32::MAX);
        black_box(run(black_box(&mut values)));
    }
}

fn for_texts(run: impl Fn(&str) -> u64) {
    for text in [
        "",
        "a",
        "a b",
        "key = value",
        "4294967296",
        "12,x,7,",
        "10.0.0.255",
        "ffffffffff",
        "éé",
        "\0a\0",
        "  \u{2003}x",
    ] {
        black_box(run(black_box(text)));
    }
}

fn for_numbers(run: impl Fn(u64, u64) -> u64) {
    const NUMBERS: [u64; 7] = [0, 1, 7, 100, 1 << 31, 1 << 32, u64::MAX];
    for a in NUMBERS {
        for b in NUMBERS {
            black_box(run(black_box(a), black_box(b)));
        }
    }
}

fn main() {
    let name = env::args().nth(1).unwrap();
    let (_, run) = RUNS.iter().find(|(known, _)| *known == name).unwrap();
    panic::set_hook(Box::new(|info| {
        println!("panic {}", info.location().unwrap())
    }));
    println!("call");
    let _ = panic::catch_unwind(black_box(run));
    println!("done");
}
