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
    fn push(&mut self, id: usize, byte: u8) -> Result<(), u8> {
        let len = self.lists[id].len();
        let reserved = self
            .owner
            .iter()
            .filter(|&&entry| entry == Some(id))
            .count();
        let extra = if len < reserved {
            0
        } else if len == 0 || self.owner.last() == Some(&Some(id)) {
            1
        } else if self.owner.len() + 2 * len <= CAPACITY {
            2 * len
        } else {
            len + 1
        };
        if self.owner.len() + extra > CAPACITY {
            return Err(byte);
        }
        if extra > 1 {
            self.abandon(id);
        }
        self.lists[id].push(byte);
        self.owner.extend(std::iter::repeat_n(Some(id), extra));
        self.peak = self.peak.max(self.owner.len());
        Ok(())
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
            let result = list.try_push(byte).map_err(|error| error.value);
            assert_eq!(result, model.push(id, byte));
            failures += usize::from(result.is_err());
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
