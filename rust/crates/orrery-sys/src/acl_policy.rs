//! Which rights an untrusted account may hold on a folder in a selection's ancestry (#1217). Pure and
//! portable, so the policy itself is under test on every platform. From
//! `packages/app/native/diagnostics/acl-policy.h`.
#![cfg_attr(not(windows), allow(dead_code, reason = "only Windows has these access masks"))]

// Windows access-mask bits, by value.
const DELETE: u32 = 0x0001_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_DELETE_CHILD: u32 = 0x0000_0040;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0000_0100;
const FILE_WRITE_EA: u32 = 0x0000_0010;

/// Below the root: anything that could rename, delete, re-permission or re-own a folder in the chain.
const ANCESTRY_REFUSED_RIGHTS: u32 = GENERIC_ALL
    | GENERIC_WRITE
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | FILE_DELETE_CHILD
    | FILE_WRITE_ATTRIBUTES
    | FILE_WRITE_EA;

/// A volume root cannot be renamed or deleted, and replacing one of its children needs DELETE on that child
/// (checked on the child itself) or FILE_DELETE_CHILD here. Windows gives a data drive's root "Authenticated
/// Users: Modify" by default, so at the root only, write, delete and attribute rights are tolerated; rights
/// that reach children or the root's own security are still refused.
const ROOT_REFUSED_RIGHTS: u32 = GENERIC_ALL | WRITE_DAC | WRITE_OWNER | FILE_DELETE_CHILD;

/// Whether an untrusted account holding `mask` on this folder makes the selection unsafe.
pub fn untrusted_rights_refused(mask: u32, volume_root: bool) -> bool {
    let refused = if volume_root {
        ROOT_REFUSED_RIGHTS
    } else {
        ANCESTRY_REFUSED_RIGHTS
    };
    mask & refused != 0
}

/// The by-value bits must be Windows' own.
#[cfg(windows)]
const _: () = {
    use windows_sys::Win32::Foundation as f;
    use windows_sys::Win32::Storage::FileSystem as s;
    assert!(DELETE == s::DELETE && WRITE_DAC == s::WRITE_DAC && WRITE_OWNER == s::WRITE_OWNER);
    assert!(GENERIC_ALL == f::GENERIC_ALL && GENERIC_WRITE == f::GENERIC_WRITE);
    assert!(FILE_DELETE_CHILD == s::FILE_DELETE_CHILD && FILE_WRITE_ATTRIBUTES == s::FILE_WRITE_ATTRIBUTES);
    assert!(FILE_WRITE_EA == s::FILE_WRITE_EA);
};

/// From `packages/app/native/diagnostics/acl-policy-test.c`.
#[cfg(test)]
mod tests {
    use super::*;

    /// The stock "Modify" grant Windows puts on a data drive's root for Authenticated Users.
    const MODIFY: u32 = 0x0013_01bf;
    const READ_EXECUTE: u32 = 0x0012_00a9;
    const FILE_ALL_ACCESS: u32 = 0x001f_01ff;
    const ADD_SUBDIRECTORY: u32 = 0x0000_0004;

    #[test]
    fn the_stock_grant_is_tolerated_at_the_volume_root_and_nothing_that_reaches_its_children() {
        for mask in [
            MODIFY,
            DELETE,
            GENERIC_WRITE,
            FILE_WRITE_ATTRIBUTES,
            FILE_WRITE_EA,
            READ_EXECUTE,
        ] {
            assert!(!untrusted_rights_refused(mask, true), "{mask:#x}");
        }
        for mask in [
            FILE_DELETE_CHILD,
            MODIFY | FILE_DELETE_CHILD,
            WRITE_DAC,
            WRITE_OWNER,
            GENERIC_ALL,
            FILE_ALL_ACCESS,
        ] {
            assert!(untrusted_rights_refused(mask, true), "{mask:#x}");
        }
    }

    #[test]
    fn below_the_root_any_mutation_right_refuses_and_reading_and_creating_do_not() {
        for mask in [
            MODIFY,
            DELETE,
            GENERIC_WRITE,
            FILE_WRITE_ATTRIBUTES,
            FILE_WRITE_EA,
            FILE_DELETE_CHILD,
            WRITE_DAC,
            WRITE_OWNER,
            GENERIC_ALL,
            FILE_ALL_ACCESS,
        ] {
            assert!(untrusted_rights_refused(mask, false), "{mask:#x}");
        }
        for mask in [READ_EXECUTE, ADD_SUBDIRECTORY] {
            assert!(!untrusted_rights_refused(mask, false), "{mask:#x}");
        }
    }
}
