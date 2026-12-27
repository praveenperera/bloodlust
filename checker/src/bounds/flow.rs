//! Each block has three path languages. A prefix can end in a callee, or follow a
//! completed call through its matching continuation. The other two languages can
//! end only at the corresponding exit of this frame

use std::iter;

use super::{End, Event, Fact, Program, Unknown};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Exit {
    Prefix,
    Return,
    Unwind,
}

impl Exit {
    pub(super) fn at(self, block: usize) -> usize {
        3 * block + self as usize
    }
}

pub(super) fn block(variable: usize) -> usize {
    variable / 3
}

/// One alternative after the events of the current block, in execution order
#[derive(Clone, Copy, Default)]
pub(super) struct Path {
    pub call: Option<usize>,
    pub next: Option<usize>,
    pub charged: bool,
}

impl Path {
    fn children(self) -> impl Iterator<Item = usize> {
        self.call.into_iter().chain(self.next)
    }

    fn alternatives(program: &Program, here: usize, exit: Exit) -> Vec<Self> {
        let mut paths = Vec::new();
        let Some(body) = &program.blocks[here].1 else {
            // an absent description allows both exits without a tick
            return vec![Self::default()];
        };
        let local = |id: super::BlockId| exit.at(program.entry(id.function) + id.index);
        if exit == Exit::Prefix {
            paths.push(Self::default());
        }
        match &body.end {
            End::Return => {
                if exit == Exit::Return {
                    paths.push(Self::default());
                } else if let Some(guard) = program.budgets[program.blocks[here].0.function.index()]
                {
                    paths.push(Self {
                        next: Some(local(guard.failure)),
                        ..Self::default()
                    });
                }
            }
            End::Unwind if exit == Exit::Unwind => paths.push(Self::default()),
            End::Unwind | End::Stop => {}
            End::Branch(first, rest) => {
                for edge in iter::once(first).chain(rest) {
                    paths.push(Self {
                        next: Some(local(edge.target())),
                        ..Self::default()
                    });
                }
            }
            End::Tick { success, failure } => {
                paths.push(Self {
                    next: Some(local(*success)),
                    charged: true,
                    call: None,
                });
                paths.push(Self {
                    next: Some(local(*failure)),
                    ..Self::default()
                });
            }
            End::Call {
                callee,
                normal,
                unwind,
            } => {
                let entry = program.entry(*callee);
                if exit == Exit::Prefix {
                    paths.push(Self {
                        call: Some(Exit::Prefix.at(entry)),
                        ..Self::default()
                    });
                }
                if let Some(id) = normal {
                    paths.push(Self {
                        call: Some(Exit::Return.at(entry)),
                        next: Some(local(*id)),
                        charged: false,
                    });
                }
                paths.push(Self {
                    call: Some(Exit::Unwind.at(entry)),
                    next: Some(local(*unwind)),
                    charged: false,
                });
            }
        }
        paths
    }
}

/// Least fixed point of finite derivations, once with all edges and once without ticks
///
/// Each child becomes possible only once. Only its immediate users have to run again
fn productive(paths: &[Vec<Path>], users: &[Vec<usize>], allow_ticks: bool) -> Vec<bool> {
    let mut possible = vec![false; paths.len()];
    let mut work = Vec::new();
    for (i, alternatives) in paths.iter().enumerate() {
        if alternatives
            .iter()
            .any(|path| path.children().next().is_none())
        {
            possible[i] = true;
            work.push(i);
        }
    }
    while let Some(child) = work.pop() {
        for &user in &users[child] {
            if !possible[user]
                && paths[user].iter().any(|path| {
                    (allow_ticks || !path.charged) && path.children().all(|v| possible[v])
                })
            {
                possible[user] = true;
                work.push(user);
            }
        }
    }
    possible
}

pub(super) struct Flow<'a> {
    pub program: &'a Program,
    pub paths: Vec<Vec<Path>>,
}

impl<'a> Flow<'a> {
    pub fn new(program: &'a Program) -> Self {
        let mut paths = Vec::with_capacity(3 * program.blocks.len());
        for i in 0..program.blocks.len() {
            for exit in [Exit::Prefix, Exit::Return, Exit::Unwind] {
                paths.push(Path::alternatives(program, i, exit));
            }
        }
        let mut users = vec![Vec::new(); paths.len()];
        for (user, alternatives) in paths.iter().enumerate() {
            for &path in alternatives {
                for child in path.children() {
                    users[child].push(user);
                }
            }
        }
        let possible = productive(&paths, &users, true);
        let free = productive(&paths, &users, false);
        for alternatives in &mut paths {
            alternatives.retain(|path| path.children().all(|v| possible[v]));
            for path in alternatives {
                // a matched continuation skips a tick iff that particular exit can skip it
                if let (Some(call), Some(_)) = (path.call, path.next) {
                    path.charged = !free[call];
                }
            }
        }
        Self { program, paths }
    }

    pub fn unknown(&self, index: usize, fact: Fact) -> Option<Unknown> {
        let (id, block) = &self.program.blocks[index];
        let Some(block) = block else {
            return Some(Unknown::Missing(id.function));
        };
        block.events.iter().find_map(|event| match event {
            Event::Unknown(affected, reason) if *affected == fact => {
                Some(Unknown::Operation(*id, *reason))
            }
            _ => None,
        })
    }
}
