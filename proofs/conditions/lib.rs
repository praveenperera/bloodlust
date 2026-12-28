//! Callee domains, independent caller obligations and reachability on real guarded functions

use bloodlust::contract;

/// End of a payload after a seven-byte header
#[contract(requires(n <= 4096), ensures(|end| u32::from(end) == 7 + u32::from(n)))]
#[cfg_attr(any(test, kani), requires_fn(frame_input))]
pub fn frame_end(n: u16) -> u16 {
    7 + n
}

/// Number of bytes still available in the frame
#[contract(requires(xs.len() <= 8), ensures(|r| r + xs.len() == 8))]
#[cfg_attr(any(test, kani), requires_fn(slice_input))]
pub fn remaining(xs: &[u8]) -> usize {
    8 - xs.len()
}

/// Advances a position by one byte
pub struct Cursor;

impl Cursor {
    /// Checks the result against the original position
    #[contract(requires(n <= 254), ensures(|r| r == n + 1))]
    #[cfg_attr(any(test, kani), requires_fn(cursor_input))]
    pub fn advance(&self, mut n: u8) -> u8 {
        n += 1;
        n
    }
}

#[cfg(kani)]
#[kani::proof]
fn payload() {
    let n: u16 = kani::any();
    kani::assume(frame_input(n));
    kani::cover!(true, "entry");
    let r = frame_end(n);
    kani::cover!(true, "return");
    kani::cover!(n == 0 && r == 7, "empty");
    kani::cover!(n == 4096 && r == 4103, "full");
}

#[cfg(kani)]
fn bytes() -> ([u8; 9], usize) {
    let n: usize = kani::any();
    (kani::any(), n.min(9))
}

#[cfg(kani)]
#[kani::proof]
fn slice() {
    let (data, n) = bytes();
    let xs = &data[..n];
    kani::assume(slice_input(xs));
    kani::cover!(true, "entry");
    let r = remaining(xs);
    kani::cover!(true, "return");
    kani::cover!(n == 0 && r == 8, "empty");
    kani::cover!(n == 8 && r == 0, "full");
}

#[cfg(kani)]
#[kani::proof]
fn method() {
    let n: u8 = kani::any();
    kani::assume(Cursor::cursor_input(n));
    kani::cover!(true, "entry");
    let r = Cursor.advance(n);
    kani::cover!(true, "return");
    kani::cover!(n == 0 && r == 1, "first");
    kani::cover!(n == 254 && r == 255, "last");
}

#[cfg(kani)]
#[kani::proof]
fn callers() {
    let n: u16 = kani::any();
    if n <= 4096 {
        assert!(frame_input(n), "payload requires");
        let r = frame_end(n);
        kani::cover!(r == 4103, "payload boundary");
    }
    let (data, len) = bytes();
    if len <= 8 {
        let xs = &data[..len];
        assert!(slice_input(xs), "slice requires");
        let r = remaining(xs);
        kani::cover!(r == 0, "slice boundary");
    }
    let position: u8 = kani::any();
    if position <= 254 {
        assert!(Cursor::cursor_input(position), "method requires");
        let r = Cursor.advance(position);
        kani::cover!(r == 255, "method boundary");
    }
}

#[cfg(test)]
mod tests {
    use super::{Cursor, frame_end, frame_input, remaining, slice_input};

    #[test]
    fn stable_build_agrees_with_caller_domains() {
        for n in 0..=u16::MAX {
            assert_eq!(frame_input(n), n <= 4096);
            if n <= 4096 {
                assert_eq!(frame_end(n), n + 7);
            }
        }
        for len in 0..=9 {
            let data = &[0u8; 9][..len];
            assert_eq!(slice_input(data), len <= 8);
            if len <= 8 {
                assert_eq!(remaining(data), 8 - len);
            }
        }
        for n in 0..=u8::MAX {
            assert_eq!(Cursor::cursor_input(n), n < u8::MAX);
            if n < u8::MAX {
                assert_eq!(Cursor.advance(n), n + 1);
            }
        }
    }
}
