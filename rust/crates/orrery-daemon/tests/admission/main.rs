//! What `orrery serve` admits, whose it is, and the corrections its runs take. From these suites of
//! packages/cli/test: request-submission-production, serve-request-wiring, admission-retry-wiring,
//! revision-bootstrap, revision-rpc-wiring, submit-settlement and admission-recovery. What they check of
//! the command line, and of the authority it submits under, stays in TypeScript.

mod admissions;
mod program;
mod requests;
mod revisions;
mod wiring;
