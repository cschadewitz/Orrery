//! Which members of a remote pool take no new steps for one run (#1237), from
//! packages/engine/src/pool-draining.ts.
//!
//! A member is draining for a run when the pool's entry lists it under `draining` in the run's
//! own configuration generation or in the current one. A member the run's generation still has
//! but the current configuration no longer lists in that pool (taken out of it, or the pool
//! removed) has left the pool: it counts as draining too, so a run bound to an older generation
//! never sends new work to a host the operator already removed. Steps bound to that member by
//! a receipt are never asked (see the orchestrator), so they still finish there.

use orrery_model::RemotePoolSpec;

/// What this needs to know of a configured pool.
pub trait Pool {
    fn id(&self) -> &str;
    fn remotes(&self) -> &[String];
    fn draining(&self) -> &[String];
}

impl Pool for RemotePoolSpec {
    fn id(&self) -> &str {
        &self.id
    }
    fn remotes(&self) -> &[String] {
        &self.remotes
    }
    fn draining(&self) -> &[String] {
        self.draining.as_deref().unwrap_or_default()
    }
}

/// `poolDrainingMembers`: `own` is the run's generation, `current` the configuration now.
pub fn pool_draining_members<P: Pool>(id: &str, own: Option<&[P]>, current: Option<&[P]>) -> Vec<String> {
    let find = |pools: Option<&'_ [P]>| pools.and_then(|pools| pools.iter().position(|pool| pool.id() == id));
    let own_pool = own.zip(find(own)).map(|(pools, at)| &pools[at]);
    let current_pool = current.zip(find(current)).map(|(pools, at)| &pools[at]);
    let mut draining: Vec<String> = Vec::new();
    let mut add = |member: &String| {
        if !draining.contains(member) {
            draining.push(member.clone());
        }
    };
    [own_pool, current_pool]
        .into_iter()
        .flatten()
        .flat_map(P::draining)
        .for_each(&mut add);
    // The TypeScript skips this when both are the same list. It finds nothing then.
    if current.is_some() {
        let now = current_pool.map_or(&[][..], P::remotes);
        own_pool
            .map_or(&[][..], P::remotes)
            .iter()
            .filter(|member| !now.contains(member))
            .for_each(&mut add);
    }
    draining
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    struct Entry(&'static str, Vec<String>, Vec<String>);
    impl Pool for Entry {
        fn id(&self) -> &str {
            self.0
        }
        fn remotes(&self) -> &[String] {
            &self.1
        }
        fn draining(&self) -> &[String] {
            &self.2
        }
    }

    fn pool(remotes: &[&str], draining: &[&str]) -> Vec<Entry> {
        let own = |ids: &[&str]| ids.iter().map(ToString::to_string).collect();
        vec![Entry("builders", own(remotes), own(draining))]
    }

    fn members(own: Option<&[Entry]>, current: Option<&[Entry]>) -> Vec<String> {
        let mut members = pool_draining_members("builders", own, current);
        members.sort();
        members
    }

    #[test]
    fn takes_draining_from_the_runs_generation_or_the_current_one() {
        let (a, b, none) = (
            pool(&["a", "b"], &["a"]),
            pool(&["a", "b"], &["b"]),
            pool(&["a", "b"], &[]),
        );
        assert_eq!(members(Some(&a), None), ["a"]);
        assert_eq!(members(Some(&none), Some(&b)), ["b"]);
        assert_eq!(members(Some(&a), Some(&b)), ["a", "b"]);
    }

    #[test]
    fn counts_a_member_the_current_configuration_took_out_of_the_pool_as_draining_for_an_older_run() {
        assert_eq!(members(Some(&pool(&["a", "b"], &[])), Some(&pool(&["b"], &[]))), ["a"]);
        // The pool is gone from the current configuration: none of its members takes new work.
        assert_eq!(members(Some(&pool(&["a", "b"], &[])), Some(&[])), ["a", "b"]);
        // A member added since is not the run's concern.
        assert!(members(Some(&pool(&["a"], &[])), Some(&pool(&["a", "c"], &[]))).is_empty());
    }

    #[test]
    fn compares_nothing_when_the_run_is_on_the_current_generation_or_there_is_one_list() {
        let same = pool(&["a", "b"], &[]);
        assert!(members(Some(&same), Some(&same)).is_empty());
        assert!(members(Some(&same), None).is_empty());
        assert!(members(None, Some(&pool(&["b"], &[]))).is_empty());
    }
}
