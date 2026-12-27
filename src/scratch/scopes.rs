//! Disjoint reservations from the high end of a buffer

use std::{array::from_fn, cell::Cell};

use super::ScratchFull;

#[derive(Clone, Copy)]
pub(super) struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn len(self) -> usize {
        self.end - self.start
    }

    /// The empty range at `position`
    const fn none(position: usize) -> Self {
        Self {
            start: position,
            end: position,
        }
    }
}

/// Nonempty reservations in address order, with free slots at the high end
///
/// A free slot holds the empty range at the end of the buffer. So the first slot always starts
/// where the cursor has to stop, and all slots are in order without a special case. Slots live
/// in the parent so even forgetting or moving a child leaves a complete map of the storage the
/// parent cannot touch
pub(super) struct Scopes<const N: usize> {
    pub(super) slots: [Cell<Span>; N],
    capacity: usize,
}

impl<const N: usize> Scopes<N> {
    pub fn new(capacity: usize) -> Self {
        Self {
            slots: from_fn(|_| Cell::new(Span::none(capacity))),
            capacity,
        }
    }

    fn is_free(&self, span: Span) -> bool {
        span.start == self.capacity
    }

    #[inline(always)]
    pub fn ceiling(&self) -> usize {
        self.slots
            .first()
            .map_or(self.capacity, |slot| slot.get().start)
    }

    // a smaller gap can be useful even when a larger one is free below it
    fn gap(&self, cursor: usize, request: Option<usize>) -> Span {
        let mut best = Span::none(cursor);
        let mut end = self.capacity;
        let spans = self.slots.iter().rev().map(Cell::get);
        for span in spans.skip_while(|span| self.is_free(*span)) {
            let gap = Span {
                start: span.end,
                end,
            };
            if request.is_some_and(|size| size <= gap.len()) {
                return gap;
            }
            if gap.len() > best.len() {
                best = gap;
            }
            end = span.start;
        }
        let first = Span { start: cursor, end };
        if first.len() > best.len() {
            first
        } else {
            best
        }
    }

    pub fn reserve(&self, cursor: usize, request: Option<usize>) -> Result<Span, ScratchFull> {
        let gap = self.gap(cursor, request);
        let size = request.unwrap_or(gap.len());
        if size == 0 {
            return Ok(Span::none(gap.end));
        }
        let last = self.slots.last().map(Cell::get);
        if size > gap.len() || !last.is_some_and(|span| self.is_free(span)) {
            return Err(ScratchFull);
        }

        let span = Span {
            start: gap.end - size,
            end: gap.end,
        };
        let mut pending = span;
        for slot in &self.slots {
            if slot.get().start > pending.start {
                pending = slot.replace(pending);
                if self.is_free(pending) {
                    break;
                }
            }
        }
        Ok(span)
    }

    pub fn release(&self, start: usize) {
        let mut slots = self.slots.iter();
        let Some(mut hole) = slots.find(|slot| slot.get().start == start) else {
            return;
        };
        // every later range moves one slot down, up to the first free one
        for slot in slots {
            let span = slot.get();
            hole.set(span);
            if self.is_free(span) {
                return;
            }
            hole = slot;
        }
        hole.set(Span::none(self.capacity));
    }
}
