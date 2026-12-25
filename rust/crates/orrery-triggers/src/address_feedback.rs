/// The artifact kind of each verify command's result (`command.kind` of the verify steps).
pub const FEEDBACK_VERIFY_KIND: &str = "feedback-verify";
/// The artifact kind of each prepare command's result (never a verify receipt).
pub const FEEDBACK_PREPARE_KIND: &str = "feedback-prepare";
/// The workflow node that runs the binding's verify vectors; only its receipts count.
pub const FEEDBACK_VERIFY_NODE: &str = "verify";
/// The artifact kind of the report `custom:feedback-report` writes.
pub const FEEDBACK_REPORT_KIND: &str = "feedback-report";

/// The receipt name of the binding's verify vector at `index` (from 0), as the verify step records it.
pub fn feedback_verify_receipt_name(index: usize) -> String {
    format!("verify-{}", index + 1)
}
