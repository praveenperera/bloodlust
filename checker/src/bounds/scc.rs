//! Iterative Kosaraju traversal, with dependencies before their users

use super::{BlockId, Cycle};

#[derive(Debug, Clone, Copy)]
pub(super) struct Link {
    pub to: usize,
    pub descend: bool,
}

pub(super) struct Components {
    pub groups: Vec<Vec<usize>>,
    pub group: Vec<usize>,
}

impl Components {
    pub fn new(edges: &[Vec<Link>]) -> Self {
        let mut reverse = vec![Vec::new(); edges.len()];
        for (from, links) in edges.iter().enumerate() {
            for link in links {
                reverse[link.to].push(from);
            }
        }
        let mut seen = vec![false; edges.len()];
        let mut order = Vec::with_capacity(edges.len());
        let mut stack = Vec::new();
        for start in 0..edges.len() {
            if seen[start] {
                continue;
            }
            seen[start] = true;
            stack.push((start, reverse[start].iter()));
            while let Some((node, incoming)) = stack.last_mut() {
                if let Some(&next) = incoming.next() {
                    if !seen[next] {
                        seen[next] = true;
                        stack.push((next, reverse[next].iter()));
                    }
                } else {
                    order.push(*node);
                    stack.pop();
                }
            }
        }
        let mut groups = Vec::new();
        let mut group = vec![usize::MAX; edges.len()];
        for start in order.into_iter().rev() {
            if group[start] != usize::MAX {
                continue;
            }
            let id = groups.len();
            group[start] = id;
            let mut members = vec![start];
            let mut i = 0;
            while i < members.len() {
                for link in &edges[members[i]] {
                    if group[link.to] == usize::MAX {
                        group[link.to] = id;
                        members.push(link.to);
                    }
                }
                i += 1;
            }
            groups.push(members);
        }
        Self { groups, group }
    }

    pub fn internal(&self, from: usize, to: usize) -> bool {
        self.group[from] == self.group[to]
    }
}

/// Find one closed walk through a chosen link per disjoint component
pub(super) struct Walks<'a> {
    components: &'a Components,
    edges: &'a [Vec<Link>],
    previous: Vec<Option<(usize, bool)>>,
}

impl<'a> Walks<'a> {
    pub fn new(components: &'a Components, edges: &'a [Vec<Link>]) -> Self {
        Self {
            components,
            edges,
            previous: vec![None; edges.len()],
        }
    }

    pub fn through(&mut self, from: usize, first: Link, site: impl Fn(usize) -> BlockId) -> Cycle {
        let mut work = vec![first.to];
        self.previous[first.to] = Some((from, first.descend));
        while self.previous[from].is_none() {
            let node = work.pop().expect("component is strongly connected");
            for &Link { to, descend } in &self.edges[node] {
                if self.components.internal(from, to) && self.previous[to].is_none() {
                    self.previous[to] = Some((node, descend));
                    work.push(to);
                }
            }
        }
        let mut path = vec![site(from)];
        let mut cursor = from;
        let mut recursive = false;
        loop {
            let (prev, descend) = self.previous[cursor].expect("walk reaches first link");
            path.push(site(prev));
            recursive |= descend;
            if cursor == first.to {
                break;
            }
            cursor = prev;
        }
        path.reverse();
        Cycle { path, recursive }
    }
}
