//! A helper can spend a loan, but cannot copy it, replace it or keep it

use std::mem;

use bloodlust::Steps;

#[cfg(feature = "broken")]
static FRESH: Steps<'static> = Steps::new(10); //~ E0015

fn needs_copy<T: Copy>() {}
fn needs_clone<T: Clone>() {}
fn needs_default<T: Default>() {}

fn main() {
    let mut budget = Steps::new(5);
    let mut other = Steps::new(8);
    needs_copy::<u64>();
    needs_clone::<u64>();
    needs_default::<u64>();
    mem::swap(&mut budget, &mut other);
    let _old = mem::replace(&mut other, Steps::new(4));
    helper(&mut budget);
    replace();
    swap();
    swap_loans();
    escape();
    parent();

    #[cfg(feature = "broken")]
    {
        needs_copy::<Steps<'_>>(); //~ E0277
        needs_clone::<Steps<'_>>(); //~ E0277
        needs_default::<Steps<'_>>(); //~ E0277
        let _ = mem::take(&mut other); //~ E0277
        other.remaining = 100; //~ E0616
    }
}

fn helper(steps: &mut Steps<'_>) {
    steps.tick().unwrap();
    #[cfg(feature = "broken")]
    let _ = mem::replace(steps, Steps::new(9)); //~ E0521
}

fn swap_loans() {
    Steps::new(4).lend(2, |left| {
        Steps::new(8).lend(6, |right| {
            left.tick().unwrap();
            right.tick().unwrap();
            #[cfg(feature = "broken")]
            mem::swap(left, right); //~ E0521
        });
    });
}

fn replace() {
    Steps::new(4).lend(2, |part| {
        part.tick().unwrap();
        #[cfg(feature = "broken")]
        let _ = mem::replace(part, Steps::new(100)); //~ E0521
    });
}

fn swap() {
    let mut other = Steps::new(9);
    Steps::new(4).lend(2, |part| {
        part.tick().unwrap();
        other.tick().unwrap();
        #[cfg(feature = "broken")]
        mem::swap(part, &mut other); //~ E0521
    });
}

fn escape() {
    #[cfg(not(feature = "broken"))]
    let mut backup = Steps::new(2);
    let mut saved = None;
    Steps::new(4).lend(2, |part| {
        part.tick().unwrap();
        #[cfg(not(feature = "broken"))]
        {
            saved = Some(&mut backup);
        }
        #[cfg(feature = "broken")]
        {
            saved = Some(part); //~ E0521
        }
    });
    saved.unwrap().tick().unwrap();
}

fn parent() {
    let mut budget = Steps::new(4);
    let body = |part: &mut Steps<'_>| {
        part.tick().unwrap();
        #[cfg(feature = "broken")]
        budget.tick().unwrap();
    };
    budget.lend(2, body); //~ E0499
}
