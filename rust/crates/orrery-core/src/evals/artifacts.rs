//! Which artifact a grader's `artifact` names (#2467): one rule for every grader, the judge included.

use indexmap::IndexMap;
use orrery_js::string::compare;
use orrery_model::Artifact;

/// What an artifact is told apart by.
pub trait EvalNamed {
    fn name(&self) -> &str;
    fn kind(&self) -> &str;
    fn version(&self) -> i64;
    fn created_at(&self) -> &str;
}

impl EvalNamed for Artifact {
    fn name(&self) -> &str {
        &self.name
    }
    fn kind(&self) -> &str {
        &self.kind
    }
    fn version(&self) -> i64 {
        self.version
    }
    fn created_at(&self) -> &str {
        &self.created_at
    }
}

/// The newest version of each name, as a run's own expressions see them.
pub fn newest_eval_artifacts<T: EvalNamed>(artifacts: &[T]) -> IndexMap<&str, &T> {
    let mut newest: IndexMap<&str, &T> = IndexMap::new();
    for a in artifacts {
        let replaces = newest.get(a.name()).is_none_or(|held| {
            held.version() < a.version() || (held.version() == a.version() && made_before(*held, a))
        });
        if replaces {
            newest.insert(a.name(), a);
        }
    }
    newest
}

pub(super) fn made_before<T: EvalNamed>(a: &T, b: &T) -> bool {
    compare(a.created_at(), b.created_at()).is_lt()
}

/// The artifact called `name`, or when none is, the most recently made one of that kind.
pub fn find_eval_artifact<'a, T: EvalNamed>(artifacts: &'a [T], name: &str) -> Option<&'a T> {
    let newest = newest_eval_artifacts(artifacts);
    newest.get(name).copied().or_else(|| {
        let of_kind = newest.into_values().filter(|a| a.kind() == name);
        of_kind.reduce(|found, a| if made_before(found, a) { a } else { found })
    })
}
