//! Whether retained continuations wait for a person after a workspace's writer fence was
//! reconciled, from packages/cli/src/first-run-recovery-fence.ts.

use std::fs;
use std::io::{ErrorKind, Result};
use std::path::Path;

use orrery_base::Json;

/// The journal's names: this version's and the one from before the rename to Orrery. An app
/// workspace set up on 0.8 keeps its names, so its journal still holds work that must stay parked.
const JOURNALS: [&str; 2] = [
    ".orrery-first-run-ownership",
    ".orca-first-run-ownership", // rename-keep: an app workspace set up on 0.8 keeps its journal
];

pub fn first_run_requires_explicit_continuation_recovery(config_dir: &Path) -> bool {
    JOURNALS
        .iter()
        .any(|name| match journal_requires_recovery(&config_dir.join(name)) {
            Ok(required) => required,
            Err(error) => error.kind() != ErrorKind::NotFound,
        })
}

fn journal_requires_recovery(journal: &Path) -> Result<bool> {
    let mut names = fs::read_dir(journal)?
        .map(|entry| Ok(entry?.file_name()))
        .collect::<Result<Vec<_>>>()?;
    if names.len() >= 256 {
        return Ok(true);
    }
    names.sort();
    for name in names {
        let Some(text) = name.to_str() else { return Ok(true) };
        let number = |prefix, suffix| {
            let digits = text.strip_prefix(prefix).and_then(|rest| rest.strip_suffix(suffix));
            digits.is_some_and(|digits: &str| digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_digit()))
        };
        let path = journal.join(&name);
        let parked = if number("", "") {
            // A same-boot reconciliation or a person-confirmed end after a restart: neither is
            // clean work completion.
            let mut parked = false;
            for record in fs::read_dir(path)? {
                let record = record?.file_name();
                parked |= record == "recovery.json" || record == "ended-after-reboot.json";
            }
            parked
        } else if number("checkpoint-", ".json") {
            // A checkpoint carries whether any attempt it folded away had been settled either way.
            match orrery_js::json::parse(&fs::read_to_string(path)?) {
                Ok(checkpoint) => checkpoint.get("recovered") != Some(&Json::Bool(false)),
                Err(_) => true,
            }
        } else {
            // Other compaction state never holds an unfolded resolution; an unknown entry keeps
            // work parked.
            !(number("checkpoint-", ".pending") || number("discarded-", ""))
        };
        if parked {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parks_work_after_anything_but_clean_ends() {
        let dir = tempfile::tempdir().unwrap();
        let parked = || first_run_requires_explicit_continuation_recovery(dir.path());
        assert!(!parked());
        let journal = dir.path().join(JOURNALS[1]);
        fs::create_dir_all(journal.join("000001")).unwrap();
        fs::write(journal.join("000001/ended.json"), "{}").unwrap();
        fs::write(journal.join("checkpoint-000002.json"), r#"{"recovered":false}"#).unwrap();
        fs::write(journal.join("checkpoint-000003.pending"), "").unwrap();
        fs::write(journal.join("discarded-000004"), "").unwrap();
        assert!(!parked());

        for (name, text) in [
            ("checkpoint-000005.json", "{}"),
            ("checkpoint-000005.json", "nonsense"),
            ("000001/recovery.json", "{}"),
            ("000001/ended-after-reboot.json", "{}"),
            ("00001", ""),
            ("checkpoint-0000001.json", r#"{"recovered":false}"#),
        ] {
            fs::write(journal.join(name), text).unwrap();
            assert!(parked(), "{name}: {text}");
            fs::remove_file(journal.join(name)).unwrap();
            assert!(!parked());
        }
        fs::remove_dir_all(&journal).unwrap();
        fs::write(&journal, "").unwrap();
        assert!(parked(), "a journal that cannot be read");
    }
}
