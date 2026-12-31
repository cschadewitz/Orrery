//! `hook-pinned-extension-2073.test.ts` (#2073): Windows starts a file by its extension, so a program's
//! pinned copy keeps it there.

use orrery_store::{pinned_program_extension, pinned_program_path};
use orrery_sys::path;
use pretty_assertions::assert_eq;

#[test]
fn on_windows_a_program_is_pinned_as_its_digest_and_its_extension() {
    let hex = "a".repeat(64);
    for (program, extension) in [
        (r"C:\hooks\Guard.CMD", ".cmd"),
        (r"C:\hooks\guard.ps1", ".ps1"),
        (r"C:\hooks.d\guard", ""),
        (r"C:\hooks\guard.exe:stream", ""),
        (r"C:\hooks\guard.a b", ""),
        // Not in the TypeScript suite: the `$` of the pattern is the end, never before a line break.
        ("C:\\hooks\\guard.exe\n", ""),
        (r"C:\hooks\guard.aaaaaaaaaaaaaaaaa", ""),
    ] {
        assert_eq!(pinned_program_extension(program, "win32"), extension, "{program}");
        assert_eq!(
            pinned_program_path("hooks", &format!("sha256:{hex}"), extension).unwrap(),
            path::join(&["hooks", "pinned", &format!("{hex}{extension}")])
        );
    }
}

#[test]
fn elsewhere_the_copy_is_named_by_its_digest_alone() {
    let hex = "a".repeat(64);
    assert_eq!(pinned_program_extension("/hooks/guard.sh", "linux"), "");
    assert_eq!(
        pinned_program_path("hooks", &format!("sha256:{hex}"), "").unwrap(),
        path::join(&["hooks", "pinned", &hex])
    );
}
