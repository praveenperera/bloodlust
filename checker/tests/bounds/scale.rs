//! One thread, one graph per sample. The longest chain is the size of the graph

use std::time::Instant;

use bloodlust_checker::graph::{MAX_EDGES, MAX_INSTANCES};

use super::{
    A, Bound, C, End, Program, R, ReturnBudget, Returns, Steps, analyze, block, body, branch, call,
    id, instances,
};

#[test]
#[ignore = "run with --release --ignored --nocapture"]
fn scale() {
    for n in [MAX_INSTANCES / 4, MAX_INSTANCES / 2, MAX_INSTANCES] {
        let (graph, ids) = instances(n);
        let mut descriptions = Vec::new();
        let mut calls = 0;
        for (i, &f) in ids.iter().enumerate() {
            // five alternatives per instance on average, with the leaf's share at the root
            let count = if i == 0 {
                10
            } else if i + 1 == n {
                0
            } else {
                5
            };
            let mut blocks = vec![block(
                &[A],
                branch(f, 1, &(2..=count + 2).collect::<Vec<_>>()),
            )];
            for j in 0..count {
                let g = ids[(i + j + 1).min(n - 1)];
                blocks.push(block(&[], call(f, g, count + 1, count + 2)));
                calls += 1;
            }
            blocks.push(block(&[C], End::Return));
            blocks.push(block(&[R], End::Unwind));
            let mut description = body(blocks);
            description.return_budget = Some(ReturnBudget {
                limit: u64::MAX,
                failure: id(f, count + 2),
            });
            descriptions.push((f, description));
        }
        assert_eq!(calls, MAX_EDGES * n / MAX_INSTANCES);
        for trial in 1..=3 {
            let input = descriptions.clone();
            let start = Instant::now();
            let program = Program::new(&graph, input).unwrap();
            let built = start.elapsed();
            let analysis = analyze(&program);
            let solved = start.elapsed();
            for (i, &f) in ids.iter().enumerate() {
                let result = analysis.summary(f);
                let expected = Bound::Finite((n - i) as u64);
                assert_eq!(result.prefixes.allocations, expected);
                assert_eq!(result.prefixes.copies, expected);
                assert_eq!(result.prefixes.relocations, expected);
                let Returns::Possible(normal) = result.returns else {
                    panic!("reachable exit")
                };
                assert_eq!(normal.allocations, expected);
                assert_eq!(normal.copies, expected);
                assert_eq!(normal.relocations, Bound::Finite(0));
                assert_eq!(result.steps, Steps::Acyclic);
                assert!(analysis.unticked(f).is_empty());
            }
            let total = start.elapsed();
            let solve = solved - built;
            println!(
                "{n} instances, {calls} calls, trial {trial}, build {built:?}, solve {solve:?}, total {total:?}"
            );
        }
    }
}

#[test]
#[ignore = "run with --release --ignored --nocapture"]
fn scale_recursive() {
    for n in [MAX_INSTANCES / 4, MAX_INSTANCES / 2, MAX_INSTANCES] {
        let (graph, ids) = instances(n);
        let descriptions: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, &f)| {
                let mut blocks = vec![block(&[A], branch(f, 1, &[2, 3, 4, 5, 6]))];
                for j in 1..=5 {
                    blocks.push(block(&[], call(f, ids[(i + j) % n], 6, 7)));
                }
                blocks.push(block(&[], End::Return));
                blocks.push(block(&[], End::Unwind));
                let mut description = body(blocks);
                description.return_budget = Some(ReturnBudget {
                    limit: (n - i) as u64,
                    failure: id(f, 7),
                });
                (f, description)
            })
            .collect();
        assert_eq!(5 * n, MAX_EDGES * n / MAX_INSTANCES);
        for trial in 1..=3 {
            let input = descriptions.clone();
            let start = Instant::now();
            let program = Program::new(&graph, input).unwrap();
            let analysis = analyze(&program);
            for (i, &f) in ids.iter().enumerate() {
                let result = analysis.summary(f);
                let Returns::Possible(normal) = result.returns else {
                    panic!("base case returns")
                };
                // the last five instances can all call the first, whose limit
                // is n. Else the largest child limit is the next instance's
                let requests = if i + 5 >= n { n + 1 } else { n - i };
                assert_eq!(normal.allocations, Bound::Finite(requests as u64));
                assert_eq!(normal.copies, Bound::Finite(0));
                assert_eq!(normal.relocations, Bound::Finite(0));
                assert!(
                    matches!(result.prefixes.allocations,Bound::Repeated(cycle) if cycle.recursive)
                );
                assert!(matches!(result.steps,Steps::Unticked(cycle) if cycle.recursive));
            }
            let total = start.elapsed();
            println!(
                "recursive {n} instances, {} calls, trial {trial}, total {total:?}",
                5 * n
            );
        }
    }
}
