//! What the hook runner and the Codex executor both ask of the system: the programs it installed that
//! only root can change, the mount table of a process, and whether a process has ended.
//!
//! Piece: HOOKS.

use orrery_sys::fs::sync as fs;

/// Where a system installs bubblewrap.
pub const CODEX_EXEC_BUBBLEWRAP_PATHS: &[&str] = &["/usr/bin/bwrap", "/bin/bwrap"];
/// Where a system installs `unshare`, which a closed executor's bubblewrap is started through.
pub const CODEX_EXEC_UNSHARE_PATHS: &[&str] = &["/usr/bin/unshare", "/bin/unshare"];

/// The bubblewrap the system installed: a file owned by root that only root can change and
/// that does not run as root. `None` when there is none.
pub fn system_bubblewrap() -> Option<String> {
    system_program(CODEX_EXEC_BUBBLEWRAP_PATHS)
}

/// The `unshare` the system installed, held to what its bubblewrap is. `None` when there is none.
pub fn system_unshare() -> Option<String> {
    system_program(CODEX_EXEC_UNSHARE_PATHS)
}

/// The first of `candidates` that is a file owned by root that only root can change and that does not
/// run as root.
pub fn system_program(candidates: &[&str]) -> Option<String> {
    let good = |path: &str| {
        let real = fs::realpath(path)?;
        let file = fs::stat(real)?;
        Ok::<_, orrery_sys::NodeError>(file.is_file() && file.uid == 0 && file.mode & 0o6022 == 0)
    };
    candidates
        .iter()
        .find(|path| good(path).unwrap_or(false))
        .map(|path| (*path).to_owned())
}

/// One line of `/proc/<pid>/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub point: String,
    pub options: Vec<String>,
    pub r#type: String,
    /// The file system the mount is of, as the kernel numbers it (`major:minor`).
    pub device: String,
    /// The mount's own number, and the number of the mount it is mounted in.
    pub id: String,
    pub parent: String,
    /// The directory of that file system the mount shows, as a path from the file system's own root.
    pub root: String,
    /// How mounts made elsewhere reach this one, as the kernel lists it (`shared:7`, `master:7`,
    /// `propagate_from:2`, `unbindable`). Empty for a mount that is private: nothing mounted in
    /// another namespace afterwards appears in it.
    pub propagation: Vec<String>,
}

/// A mount point as `/proc/<pid>/mountinfo` spells it (`\040` for a space), read back.
fn mount_path(spelled: &str) -> String {
    let mut out = String::with_capacity(spelled.len());
    let mut rest = spelled;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let octal = rest
            .get(at + 1..at + 4)
            .filter(|digits| digits.bytes().all(|byte| (b'0'..=b'7').contains(&byte)))
            .and_then(|digits| u32::from_str_radix(digits, 8).ok())
            .and_then(char::from_u32);
        match octal {
            Some(char) => {
                out.push(char);
                rest = &rest[at + 4..];
            }
            None => {
                out.push('\\');
                rest = &rest[at + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The mount table of a process, each line as it is. Which mount is on top of which is not in their order.
pub fn parse_mount_info(text: &str) -> Vec<Mount> {
    let mut mounts = Vec::new();
    for line in text.split('\n') {
        let fields: Vec<&str> = line.split(' ').collect();
        let Some(dash) = fields.iter().position(|field| *field == "-") else {
            continue;
        };
        if fields.len() < 7 || dash < 6 || dash + 1 >= fields.len() {
            continue;
        }
        mounts.push(Mount {
            point: mount_path(fields[4]),
            options: fields[5].split(',').map(str::to_owned).collect(),
            r#type: fields[dash + 1].to_owned(),
            device: fields[2].to_owned(),
            id: fields[0].to_owned(),
            parent: fields[1].to_owned(),
            root: mount_path(fields[3]),
            propagation: fields[6..dash].iter().map(|field| (*field).to_owned()).collect(),
        });
    }
    mounts
}

/// What the kernel shows of a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessSeen {
    There,
    Ended,
    Unseen,
}

/// What the kernel shows of a process, read through a descriptor for its `/proc` directory.
///
/// `Ended` is said only on the kernel's own word, and there are two such words. One: the read
/// is answered "no such process" (`ESRCH`), which through a descriptor means this very process
/// was reaped. Two: the process is listed finished (`Z`) with no thread but its first left.
/// A finished first thread alone is not that, because the others can still be running. For
/// the first process of a pid namespace either word also says the rest of the namespace is
/// gone: its last thread ends every other process there and waits for them before it finishes.
///
/// Anything else that is not a readable, running process is `Unseen`: a read that failed for
/// another reason (no descriptor to spare, no leave, no such file), or text Orrery cannot read
/// the state and thread count from. Not being able to look is not having seen it end.
pub fn codex_exec_process_seen(directory: &str) -> ProcessSeen {
    let stat = match fs::read_text(format!("{directory}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.is("ESRCH") => return ProcessSeen::Ended,
        Err(_) => return ProcessSeen::Unseen,
    };
    // The name is in brackets and can hold anything, so the fields are counted from its end.
    let Some((_, rest)) = stat.rsplit_once(") ") else {
        return ProcessSeen::Unseen;
    };
    let mut fields = rest.split(' ');
    let (Some(state), Some(threads)) = (fields.next(), fields.nth(16)) else {
        return ProcessSeen::Unseen;
    };
    let digits = !threads.is_empty() && threads.bytes().all(|byte| byte.is_ascii_digit());
    if !(state.len() == 1 && state.as_bytes()[0].is_ascii_alphabetic() && digits) {
        return ProcessSeen::Unseen;
    }
    match state {
        "Z" if threads == "1" => ProcessSeen::Ended,
        // `X` is a process on its way out of the table: not running, and not yet said to be gone.
        "Z" | "X" => ProcessSeen::Unseen,
        _ => ProcessSeen::There,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mount(id: &str, parent: &str, point: &str, options: &[&str], kind: &str, device: &str) -> Mount {
        Mount {
            point: point.into(),
            options: options.iter().map(|option| (*option).to_owned()).collect(),
            r#type: kind.into(),
            device: device.into(),
            id: id.into(),
            parent: parent.into(),
            root: "/".into(),
            propagation: vec![],
        }
    }

    #[test]
    fn each_mount_point_is_read_as_it_is_spelled_later_mounts_last() {
        let table = [
            r"31 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw",
            r"77 31 8:1 /home/u/my\040store /home/u/my\040store ro,relatime - ext4 /dev/sda1 rw",
            r"78 77 0:55 / /home/u/my\040store/private ro,nosuid,nodev,relatime - tmpfs tmpfs rw,mode=755",
            r"79 31 0:56 / /tab\011and\134slash rw master:3 shared:9 - tmpfs tmpfs rw",
            "not a mount line",
        ]
        .join("\n");
        assert_eq!(
            parse_mount_info(&table),
            [
                Mount {
                    propagation: vec!["shared:1".into()],
                    ..mount("31", "1", "/", &["rw", "relatime"], "ext4", "8:1")
                },
                Mount {
                    root: "/home/u/my store".into(),
                    ..mount("77", "31", "/home/u/my store", &["ro", "relatime"], "ext4", "8:1")
                },
                mount(
                    "78",
                    "77",
                    "/home/u/my store/private",
                    &["ro", "nosuid", "nodev", "relatime"],
                    "tmpfs",
                    "0:55"
                ),
                Mount {
                    propagation: vec!["master:3".into(), "shared:9".into()],
                    ..mount("79", "31", "/tab\tand\\slash", &["rw"], "tmpfs", "0:56")
                },
            ]
        );
        assert_eq!(mount_path(r"/a\9\04"), r"/a\9\04");
    }

    #[cfg(unix)]
    #[test]
    fn a_system_program_is_a_file_only_root_can_change() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_str().unwrap();
        let mine = format!("{root}/bwrap");
        std::fs::write(&mine, "").unwrap();
        // This test may run as root, so its own file is refused for its mode and not for its owner.
        for mode in [0o775, 0o757, 0o4755, 0o2755] {
            std::fs::set_permissions(&mine, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(system_program(&[&mine]), None, "{mode:o}");
        }
        assert_eq!(system_program(&[&format!("{root}/missing"), root]), None);
        assert_eq!(system_program(&[]), None);
        assert_eq!(system_program(&["/no/such", "/bin/sh"]).as_deref(), Some("/bin/sh"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_has_ended_only_on_the_kernels_word() {
        use std::os::fd::AsRawFd;
        let mut child = std::process::Command::new("/bin/sleep").arg("60").spawn().unwrap();
        let directory = std::fs::File::open(format!("/proc/{}", child.id())).unwrap();
        let through = format!("/proc/self/fd/{}", directory.as_raw_fd());
        assert_eq!(codex_exec_process_seen(&through), ProcessSeen::There);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(codex_exec_process_seen(&through), ProcessSeen::Ended);

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_str().unwrap();
        for missing in [root, "/proc/self/fd/987654", "/proc/2147483646"] {
            assert_eq!(codex_exec_process_seen(missing), ProcessSeen::Unseen, "{missing}");
        }
        let seen = |text: &str| {
            std::fs::write(temp.path().join("stat"), text).unwrap();
            codex_exec_process_seen(root)
        };
        let stat = |state: &str, threads: &str, name: &str| {
            format!("7 ({name}) {state} {} {threads} 0 0", vec!["0"; 16].join(" "))
        };
        for text in ["", "7", "7 (a", "7 (a) S", "7 (a) S 1 2 3"] {
            assert_eq!(seen(text), ProcessSeen::Unseen, "{text}");
        }
        for (state, threads) in [("SS", "1"), ("1", "1"), ("S", "x"), ("S", ""), ("Z", "2"), ("X", "1")] {
            assert_eq!(
                seen(&stat(state, threads, "a")),
                ProcessSeen::Unseen,
                "{state} {threads}"
            );
        }
        assert_eq!(seen(&stat("S", "7", "a")), ProcessSeen::There);
        assert_eq!(seen(&stat("R", "1", "a")), ProcessSeen::There);
        assert_eq!(seen(&stat("Z", "1", "a")), ProcessSeen::Ended);
        assert_eq!(seen(&stat("S", "3", "a) Z 1 (b")), ProcessSeen::There);
    }
}
