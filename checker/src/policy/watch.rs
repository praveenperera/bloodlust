//! Which values the crate-wide check follows until they are finished

use std::{
    collections::BTreeSet,
    fmt::{self, Display, Formatter},
    str::FromStr,
};

use serde::{Deserialize, Serialize};
#[cfg(verus_only)]
use vstd::prelude::*;

use super::InvalidValue;

/// Public path of the type that every crate can use without asking for it in its manifest
const DUTY: &str = "bloodlust::linear::Duty";

const REPEATED: &str = "list of different must-finish types";

/// Type of the standard library that a manifest can ask to have finished
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum MustFinish {
    /// A thread that nobody joins can outlive the work that depends on it
    JoinHandle,
    /// A dropped writer hides the error of its last write
    BufWriter,
}

impl MustFinish {
    /// Every type with a review
    pub const ALL: [Self; 2] = [Self::JoinHandle, Self::BufWriter];

    /// Returns the public path of the type, which is also its name in a manifest
    pub const fn path(self) -> &'static str {
        match self {
            Self::JoinHandle => "std::thread::JoinHandle",
            Self::BufWriter => "std::io::BufWriter",
        }
    }
}

impl Display for MustFinish {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.path())
    }
}

impl FromStr for MustFinish {
    type Err = InvalidValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.path() == value)
            .ok_or_else(|| {
                InvalidValue::new(
                    "must-finish type, use `std::thread::JoinHandle` or `std::io::BufWriter`",
                    value,
                )
            })
    }
}

impl TryFrom<String> for MustFinish {
    type Error = InvalidValue;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<MustFinish> for String {
    fn from(value: MustFinish) -> Self {
        value.path().to_owned()
    }
}

/// The public type a single ownership search follows
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Followed {
    /// All runtime versions share a public name
    Duty,
    /// A type requested in the manifest
    Library(MustFinish),
}

impl TryFrom<String> for Followed {
    type Error = InvalidValue;

    fn try_from(path: String) -> Result<Self, Self::Error> {
        if path == DUTY {
            Ok(Self::Duty)
        } else {
            MustFinish::try_from(path).map(Self::Library)
        }
    }
}

impl From<Followed> for String {
    fn from(value: Followed) -> Self {
        match value {
            Followed::Duty => DUTY.to_owned(),
            Followed::Library(name) => name.into(),
        }
    }
}

/// Values that the check of a crate follows, which are never none
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Watch {
    duty: bool,
    must_finish: BTreeSet<MustFinish>,
}

impl Watch {
    /// Returns whether a finding belongs to this inventory
    pub fn contains(&self, subject: Followed) -> bool {
        match subject {
            Followed::Duty => self.duty,
            Followed::Library(name) => self.must_finish.contains(&name),
        }
    }

    /// Returns `None` when there is nothing to follow
    pub fn new(duty: bool, must_finish: BTreeSet<MustFinish>) -> Option<Self> {
        (duty || !must_finish.is_empty()).then_some(Self { duty, must_finish })
    }

    /// Returns whether the crate handles a `bloodlust::linear::Duty`
    pub const fn duty(&self) -> bool {
        self.duty
    }

    /// Returns the types that the manifest asks for
    pub const fn must_finish(&self) -> &BTreeSet<MustFinish> {
        &self.must_finish
    }

    /// Lists the public path of each type
    pub fn paths(&self) -> impl Iterator<Item = &'static str> {
        let duty = self.duty.then_some(DUTY);

        duty.into_iter()
            .chain(self.must_finish.iter().map(|name| name.path()))
    }
}

impl Display for Watch {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.paths().collect::<Vec<_>>().join(", "))
    }
}

impl From<Watch> for Vec<String> {
    fn from(watch: Watch) -> Self {
        watch.paths().map(str::to_owned).collect()
    }
}

impl TryFrom<Vec<String>> for Watch {
    type Error = InvalidValue;

    fn try_from(paths: Vec<String>) -> Result<Self, Self::Error> {
        let (duties, others) = paths
            .into_iter()
            .partition::<Vec<_>, _>(|path| path == DUTY);
        if duties.len() > 1 {
            return Err(InvalidValue::new(REPEATED, DUTY));
        }
        let names = others
            .into_iter()
            .map(MustFinish::try_from)
            .collect::<Result<Vec<_>, _>>()?;

        Self::new(!duties.is_empty(), parse_must_finish(names)?)
            .ok_or_else(|| InvalidValue::new("list of must-finish types", ""))
    }
}

/// Refuses a repeated name, because the second one is probably a mistake for another
///
/// # Errors
///
/// Fails on a repeated name
pub fn parse_must_finish(
    names: impl IntoIterator<Item = MustFinish>,
) -> Result<BTreeSet<MustFinish>, InvalidValue> {
    let mut unique = BTreeSet::new();
    for name in names {
        if !unique.insert(name) {
            return Err(InvalidValue::new(REPEATED, name.path()));
        }
    }

    Ok(unique)
}
