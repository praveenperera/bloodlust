//! Records what the real allocator does, for the replay through the Lean model in `proofs/scratch/lean`
//!
//! `just prove-scratch` runs this and compares every result and counter with the model. Without a file
//! to write to there is nothing to test, so an ordinary test run ignores it

#![cfg(feature = "scratch")]
#![cfg_attr(miri, feature(allocator_api))]

use std::{
    alloc::{Allocator, Layout},
    env,
    fs::File,
    io::{LineWriter, Write},
    mem::MaybeUninit,
    ptr::NonNull,
};

use bloodlust::Scratch;

/// Every line reaches the file at once, so a defect that ends the program leaves the steps before it
type Trace = LineWriter<File>;

const RUNS: u32 = 60;
const STEPS: u32 = 120;

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % end
    }

    fn layout(&mut self) -> Layout {
        // sizes around the limits of a word have to be refused without an overflow
        let size = match self.below(40) {
            0 => isize::MAX as usize - 63,
            _ => self.below(24),
        };
        Layout::from_size_align(size, 1 << self.below(6)).unwrap()
    }
}

/// A scope that the program can still use, with what it owns
struct Node<const N: usize> {
    id: usize,
    scratch: *mut Scratch<'static, N>,
    blocks: Vec<(NonNull<u8>, Layout)>,
    kids: Vec<Node<N>>,
}

impl<const N: usize> Node<N> {
    fn new(id: usize, scratch: Scratch<'static, N>) -> Self {
        Self {
            id,
            scratch: Box::into_raw(Box::new(scratch)),
            blocks: Vec::new(),
            kids: Vec::new(),
        }
    }

    fn scratch(&self) -> &'static Scratch<'static, N> {
        // SAFETY: a node leaves the tree before its scope is dropped or reset
        unsafe { &*self.scratch }
    }

    fn pick(&mut self, random: &mut Random) -> &mut Self {
        if self.kids.is_empty() || random.below(3) == 0 {
            return self;
        }
        let index = random.below(self.kids.len());
        self.kids[index].pick(random)
    }

    fn state(&self, out: &mut Trace) {
        let (id, scratch) = (self.id, self.scratch());
        let (used, peak, left) = (scratch.used(), scratch.peak(), scratch.remaining());
        let capacity = scratch.capacity();
        writeln!(out, "state {id} {capacity} {used} {peak} {left}").unwrap();
        self.kids.iter().for_each(|kid| kid.state(out));
    }

    fn step(&mut self, next: &mut usize, random: &mut Random, out: &mut Trace) {
        let (id, scratch) = (self.id, self.scratch());
        match random.below(16) {
            0..5 => {
                let layout = random.layout();
                let result = scratch.allocate(layout);
                self.returned(None, layout, result.ok(), out);
            }
            5..8 if !self.blocks.is_empty() => {
                let index = random.below(self.blocks.len());
                let (ptr, layout) = self.blocks.swap_remove(index);
                let (start, size, align) = (ptr.addr(), layout.size(), layout.align());
                writeln!(out, "free {id} {start} {size} {align}").unwrap();
                // SAFETY: the block is live and has this layout
                unsafe { (&scratch).deallocate(ptr, layout) };
            }
            8..12 if !self.blocks.is_empty() => {
                let index = random.below(self.blocks.len());
                let (ptr, old) = self.blocks[index];
                let layout = random.layout();
                // SAFETY: the block is live and has the old layout, and the call fits the sizes
                let result = unsafe {
                    if layout.size() >= old.size() {
                        (&scratch).grow(ptr, old, layout)
                    } else {
                        (&scratch).shrink(ptr, old, layout)
                    }
                };
                if result.is_ok() {
                    self.blocks.swap_remove(index);
                }
                self.returned(Some((ptr, old)), layout, result.ok(), out);
            }
            12..14 => {
                let limit = (random.below(3) != 0).then(|| random.below(48));
                let result = match limit {
                    Some(bytes) => scratch.scope_with_limit(bytes),
                    None => scratch.scope(),
                };
                let limit = limit.map_or("-".to_owned(), |bytes| bytes.to_string());
                match result {
                    Ok(child) => {
                        *next += 1;
                        let capacity = child.capacity();
                        writeln!(out, "scope {id} {limit} ok {next} {capacity}").unwrap();
                        if capacity != 0 {
                            self.kids.push(Node::new(*next, child));
                        }
                    }
                    Err(_) => writeln!(out, "scope {id} {limit} full").unwrap(),
                }
            }
            14 if !self.kids.is_empty() => {
                let index = random.below(self.kids.len());
                let kid = self.kids.swap_remove(index);
                if random.below(3) != 0 {
                    writeln!(out, "drop {}", kid.id).unwrap();
                    // SAFETY: the whole subtree has left the tree. Its blocks and children are
                    // forgotten, as `mem::forget` allows
                    drop(unsafe { Box::from_raw(kid.scratch) });
                } else {
                    writeln!(out, "forget {}", kid.id).unwrap();
                }
            }
            15 if random.below(4) == 0 => {
                self.kids.clear();
                self.blocks.clear();
                writeln!(out, "reset {id}").unwrap();
                // SAFETY: nothing in the tree borrows from the scope any more
                unsafe { (*self.scratch).reset() };
            }
            _ => {}
        }
    }

    /// Records an allocation, or a resize when there is an old block
    fn returned(
        &mut self,
        old: Option<(NonNull<u8>, Layout)>,
        layout: Layout,
        result: Option<NonNull<[u8]>>,
        out: &mut Trace,
    ) {
        let (id, size, align) = (self.id, layout.size(), layout.align());
        match old {
            None => write!(out, "alloc {id} {size} {align}").unwrap(),
            Some((ptr, old)) => {
                let (start, old_size, old_align) = (ptr.addr(), old.size(), old.align());
                let old = format_args!("{start} {old_size} {old_align}");
                write!(out, "resize {id} {old} {size} {align}").unwrap();
            }
        }
        match result {
            Some(block) => {
                assert_eq!(block.len(), size);
                let start = block.cast::<u8>().addr();
                assert_eq!(start.get() % align, 0);
                writeln!(out, " ok {start}").unwrap();
                self.blocks.push((block.cast(), layout));
            }
            None => writeln!(out, " full").unwrap(),
        }
    }
}

fn record<const N: usize>(random: &mut Random, out: &mut Trace) {
    for _ in 0..RUNS {
        let (skip, capacity) = (random.below(32), random.below(200));
        let storage = Box::leak(Box::new_uninit_slice(skip + capacity));
        let storage: &mut [MaybeUninit<u8>] = &mut storage[skip..];
        let base = storage.as_ptr().addr();
        writeln!(out, "new {base} {capacity} {N}").unwrap();
        let mut root = Node::new(0, Scratch::<N>::with_slots(storage));
        let mut next = 0;
        for _ in 0..STEPS {
            root.pick(random).step(&mut next, random, out);
            root.state(out);
        }
    }
}

#[test]
#[ignore = "writes a trace for `just prove-scratch`"]
fn record_trace() {
    let path = env::var_os("SCRATCH_TRACE").expect("SCRATCH_TRACE names the file to write");
    let mut out = LineWriter::new(File::create(path).unwrap());
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    record::<0>(&mut random, &mut out);
    record::<1>(&mut random, &mut out);
    record::<2>(&mut random, &mut out);
    record::<3>(&mut random, &mut out);
    record::<4>(&mut random, &mut out);
    record::<7>(&mut random, &mut out);
    record::<16>(&mut random, &mut out);
    writeln!(out, "end").unwrap();
}
