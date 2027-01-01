//! Why files may be missing from a list (#2544), and the sentence for each. None of them names a file.
//! From packages/daemon/src/files/list/gaps.ts.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// In the order their sentences are given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Gap {
    NoStart,
    OwnFolder,
    Elsewhere,
    Changed,
    Untracked,
    Nested,
    Limit,
    Names,
    Many,
    Gone,
    Unreadable,
    Host,
    Unsupported,
}

impl Gap {
    fn sentence(self) -> &'static str {
        match self {
            Gap::NoStart => {
                "No commit was recorded for where the run began, so files that a command made or changed are not listed."
            }
            Gap::OwnFolder => {
                "Files that a command made or changed in a folder that a step had to itself are not listed."
            }
            Gap::Elsewhere => "Files of a step that another daemon ran are not listed, but for those it delivered.",
            Gap::Changed => {
                "Git could not compare the folder with the commit the run began at, so changed files may be missing."
            }
            Gap::Untracked => "Git could not say which files in the folder are new, so some may be missing.",
            Gap::Nested => "Files in submodules and in repositories inside the folder are not listed.",
            Gap::Limit => "There are too many changes in the folder to look through, so some files are not listed.",
            Gap::Names => "Some files are not listed because of what is in their names.",
            Gap::Many => "The run names more files than a list holds, so some are not listed.",
            Gap::Gone => "The folder the run worked in is not there any more, so its files are not listed.",
            Gap::Unreadable => "A folder the run worked in could not be read, so the files there are not listed.",
            Gap::Host => "The host the run worked on did not answer, so the files in its folder are not listed.",
            Gap::Unsupported => {
                "This daemon cannot look into the folder the run worked in, so the files there are not listed."
            }
        }
    }
}

pub fn incomplete(gaps: &BTreeSet<Gap>) -> Option<String> {
    let sentences: Vec<&str> = gaps.iter().map(|gap| gap.sentence()).collect();
    (!sentences.is_empty()).then(|| sentences.join(" "))
}
