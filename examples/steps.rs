//! Choose a unit of work, charge it before changing data, then resume or retry
//!
//! Run with `cargo run --example steps`

use bloodlust::{Steps, StepsExhausted};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: MiMalloc = MiMalloc;

// one step per byte examined, including the first separator
fn word<'a>(input: &'a str, steps: &mut Steps<'_>) -> Result<&'a str, StepsExhausted> {
    for (index, byte) in input.bytes().enumerate() {
        steps.tick()?;
        if !byte.is_ascii_alphabetic() {
            return Ok(&input[..index]);
        }
    }
    Ok(input)
}

// charge before advancing so the next search starts at the first untested item
fn find_even(input: &mut &[u32], steps: &mut Steps<'_>) -> Result<Option<u32>, StepsExhausted> {
    while let Some((&item, tail)) = input.split_first() {
        steps.tick()?;
        *input = tail;
        if item.is_multiple_of(2) {
            return Ok(Some(item));
        }
    }
    Ok(None)
}

enum Tree<'a> {
    Leaf(u32),
    Branch(&'a Tree<'a>, &'a Tree<'a>),
}

// both branches draw from the same budget, one step per node
fn largest(tree: &Tree<'_>, steps: &mut Steps<'_>) -> Result<u32, StepsExhausted> {
    steps.tick()?;
    match tree {
        Tree::Leaf(value) => Ok(*value),
        Tree::Branch(left, right) => Ok(largest(left, steps)?.max(largest(right, steps)?)),
    }
}

fn main() -> Result<(), StepsExhausted> {
    let input = "open file";
    let mut request = Steps::new(10);
    let preview = request.lend(2, |part| word(input, part));
    assert_eq!(preview, Err(StepsExhausted));
    assert_eq!(word(input, &mut request)?, "open");
    assert_eq!(request.used(), 7);

    let mut items: &[u32] = &[3, 5, 8, 13];
    assert_eq!(
        find_even(&mut items, &mut Steps::new(2)),
        Err(StepsExhausted)
    );
    assert_eq!(items, [8, 13]);
    assert_eq!(find_even(&mut items, &mut Steps::new(1))?, Some(8));
    assert_eq!(items, [13]);

    let tree = Tree::Branch(
        &Tree::Leaf(7),
        &Tree::Branch(&Tree::Leaf(9), &Tree::Leaf(4)),
    );
    assert_eq!(largest(&tree, &mut Steps::new(4)), Err(StepsExhausted));
    assert_eq!(largest(&tree, &mut Steps::new(5))?, 9);
    Ok(())
}
