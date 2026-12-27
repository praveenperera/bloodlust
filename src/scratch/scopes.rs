//! Disjoint reservations from the high end of a buffer

use std::cell::Cell;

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
}

/// Nonempty reservations in address order, with empty slots at the high end
///
/// Slots live in the parent so even forgetting or moving a child leaves a complete
/// map of the storage the parent cannot touch
pub(super) struct Scopes<const N: usize> {
    pub(super) slots: [Cell<Option<Span>>; N],
    capacity: usize,
}

impl<const N: usize> Scopes<N> {
    pub fn new(capacity: usize) -> Self {
        Self {
            slots: [const { Cell::new(None) }; N],
            capacity,
        }
    }

    pub fn ceiling(&self) -> usize {
        self.slots
            .first()
            .and_then(Cell::get)
            .map_or(self.capacity, |s| s.start)
    }

    // a smaller gap can be useful even when a larger one is free below it
    fn gap(&self, cursor: usize, request: Option<usize>) -> Span {
        let mut best = Span {
            start: cursor,
            end: cursor,
        };
        let mut end = self.capacity;
        for span in self.slots.iter().rev().filter_map(Cell::get) {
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
            return Ok(Span {
                start: gap.end,
                end: gap.end,
            });
        }
        if size > gap.len() || !self.slots.last().is_some_and(|slot| slot.get().is_none()) {
            return Err(ScratchFull);
        }

        let span = Span {
            start: gap.end - size,
            end: gap.end,
        };
        let mut pending = Some(span);
        for slot in &self.slots {
            if slot.get().is_none_or(|old| old.start > span.start) {
                pending = slot.replace(pending);
                if pending.is_none() {
                    break;
                }
            }
        }
        Ok(span)
    }

    pub fn release(&self, start: usize) {
        let mut next = None;
        for slot in self.slots.iter().rev() {
            match slot.get() {
                Some(span) if span.start >= start => next = slot.replace(next),
                Some(_) => break,
                None => {}
            }
        }
    }
}
