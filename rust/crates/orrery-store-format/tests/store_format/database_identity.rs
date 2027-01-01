//! From packages/store/test/sqlite-switch-back.test.ts: how a switch names the database file it
//! journals. The switches themselves refuse on Windows, but this rule is the same on every platform.

use orrery_store_format::store_format_switch::database_identity;
use orrery_sys::fs::{Stat, sync as fs};
use pretty_assertions::assert_eq;

use crate::support::TempStore;

/// The identity of a file with these numbers.
fn identity(dev: u64, ino: u64, birthtime_ns: i128, ctime_ns: i128) -> String {
    let store = TempStore::made();
    database_identity(&Stat {
        dev,
        ino,
        birthtime_ns,
        ctime_ns,
        ..fs::stat(&store.dir).unwrap()
    })
}

#[test]
fn counts_a_birth_time_only_when_the_platform_can_vouch_for_it() {
    // A real birth time: earlier than the change time, since the database was written after it was created.
    assert_eq!(identity(7, 42, 100, 200), "7:42:100");
    // None reported (0), or the change time reported in its place: the device and inode alone.
    for birthtime in [0, 200, 300] {
        assert_eq!(identity(7, 42, birthtime, 200), "7:42");
    }
}

/// Node's bigint stats are signed 64-bit numbers. An Orrery on Node may settle a switch this one
/// journaled, or the other way round, so both must write the same text.
#[test]
fn writes_a_device_or_inode_number_of_2_63_or_more_signed_as_node_does() {
    let largest = i64::MAX.cast_unsigned();
    assert_eq!(
        identity(largest, largest, 100, 200),
        "9223372036854775807:9223372036854775807:100"
    );
    assert_eq!(identity(largest + 1, 42, 100, 200), "-9223372036854775808:42:100");
    assert_eq!(identity(7, u64::MAX, 100, 200), "7:-1:100");
    assert_eq!(identity(u64::MAX, largest + 1, 0, 200), "-1:-9223372036854775808");
}
