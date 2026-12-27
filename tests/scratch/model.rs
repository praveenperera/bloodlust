//! Tracks each byte of a small buffer independently of the allocator's cursor

use std::mem::MaybeUninit;

use bloodlust::{Scratch, ScratchVecExt};

const CAPACITY: usize = 37;
const LISTS: usize = 5;

#[derive(Default)]
struct Model {
    // a moved or freed interior block leaves a hole until all lists are empty
    owner: Vec<Option<usize>>,
    lists: [Vec<u8>; LISTS],
    peak: usize,
}

impl Model {
    /// Adds all bytes or none
    fn add(&mut self, id: usize, bytes: &[u8]) -> bool {
        let len = self.lists[id].len();
        let reserved = self
            .owner
            .iter()
            .filter(|&&entry| entry == Some(id))
            .count();
        let needed = len + bytes.len();
        let moves = reserved > 0 && self.owner.last() != Some(&Some(id));
        let extra = if needed <= reserved {
            0
        } else if !moves {
            needed - reserved
        } else if needed < 2 * reserved && self.owner.len() + 2 * reserved <= CAPACITY {
            2 * reserved
        } else {
            needed
        };
        if self.owner.len() + extra > CAPACITY {
            return false;
        }
        if extra > 0 && moves {
            self.abandon(id);
        }
        self.lists[id].extend(bytes);
        self.owner.extend(std::iter::repeat_n(Some(id), extra));
        self.peak = self.peak.max(self.owner.len());
        true
    }

    fn abandon(&mut self, id: usize) {
        for byte in &mut self.owner {
            if *byte == Some(id) {
                *byte = None;
            }
        }
    }

    fn free(&mut self, id: usize) {
        self.lists[id].clear();
        while self.owner.last() == Some(&Some(id)) {
            self.owner.pop();
        }
        self.abandon(id);
        if self.lists.iter().all(Vec::is_empty) {
            self.owner.clear();
        }
    }
}

#[test]
fn randomized_interleaved_vectors_match_a_byte_map() {
    let mut bytes = [MaybeUninit::uninit(); CAPACITY];
    let base = bytes.as_ptr().addr();
    let scratch = Scratch::new(&mut bytes);
    let mut lists = [const { None }; LISTS];
    let mut model = Model::default();
    let mut seed = 0xac81_b3d2_u32;
    let mut failures = 0;
    let mut moves = 0;
    for _ in 0..if cfg!(miri) { 256 } else { 20_000 } {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let id = seed as usize % LISTS;
        if seed >> 30 == 0 {
            lists[id] = None;
            model.free(id);
        } else {
            let byte = (seed >> 8) as u8;
            let list = lists[id].get_or_insert_with(|| Vec::<u8, _>::new_in(&scratch));
            let before = (!list.is_empty()).then(|| list.as_ptr().addr());
            let added = if seed & (1 << 20) == 0 {
                let result = list.try_push(byte).map_err(|error| error.value);
                let fits = model.add(id, &[byte]);
                assert_eq!(result, if fits { Ok(()) } else { Err(byte) });
                fits
            } else {
                let bytes = [byte, !byte, byte ^ 0x55];
                let bytes = &bytes[..(seed >> 21) as usize % 4];
                let fits = model.add(id, bytes);
                assert_eq!(list.try_extend_from_slice(bytes).is_ok(), fits);
                fits
            };
            failures += usize::from(!added);
            moves += usize::from(before.is_some_and(|old| old != list.as_ptr().addr()));
        }
        for (key, list) in lists.iter().enumerate() {
            let actual = list.as_deref().unwrap_or_default();
            assert_eq!(actual, model.lists[key]);
            if !actual.is_empty() {
                let start = model
                    .owner
                    .iter()
                    .position(|&owner| owner == Some(key))
                    .unwrap();
                assert_eq!(actual.as_ptr().addr(), base + start);
            }
        }
        assert_eq!(scratch.used(), model.owner.len());
        assert_eq!(scratch.remaining(), CAPACITY - model.owner.len());
        assert_eq!(scratch.peak(), model.peak);
    }
    assert!(moves > 0 && failures > 0);
}
