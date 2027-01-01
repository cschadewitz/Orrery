//! What tries the patterns of eval graders, alone, for this crate's tests.

use std::process::ExitCode;

use orrery_core::evals::{EVAL_PATTERNS_ARGUMENT, eval_patterns_main};

fn main() -> ExitCode {
    match std::env::args().nth(1) {
        Some(argument) if argument == EVAL_PATTERNS_ARGUMENT => eval_patterns_main(),
        _ => ExitCode::FAILURE,
    }
}
