//! Workflow drafts, by the scripts of the TypeScript's own tests.

use orrery_vectors::load;

use crate::workspace;

#[test]
fn drafts_do_what_the_typescript_does() {
    load("config/workflow-drafts.scripts").check_values(workspace::answer);
}
