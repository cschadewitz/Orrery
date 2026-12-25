//! Which start of which machine this process runs in, as far as it can be proven: what a file lock's owner
//! token records, and what a contender compares it with. From `file-lock.ts`.

use std::sync::OnceLock;

use crate::{crypto, fs, os};

/// The domain a pid is meaningful in, positively established, or `None`: on Linux, this kernel boot
/// (`/proc/sys/kernel/random/boot_id`) and this process's pid namespace (`/proc/self/ns/pid`). The same rule
/// the permission sidecar's lock uses (#1040). Elsewhere there is none.
pub fn liveness_domain() -> Option<&'static str> {
    static DOMAIN: OnceLock<Option<String>> = OnceLock::new();
    DOMAIN
        .get_or_init(|| {
            if !cfg!(target_os = "linux") {
                return None;
            }
            let boot = fs::sync::read_text("/proc/sys/kernel/random/boot_id").ok()?;
            let boot = boot.trim();
            let namespace = fs::sync::readlink("/proc/self/ns/pid").ok()?;
            (is_uuid(boot) && is_pid_namespace(&namespace)).then(|| format!("linux:{boot}:{namespace}"))
        })
        .as_deref()
}

/// `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`
fn is_uuid(text: &str) -> bool {
    let lengths = [8, 4, 4, 4, 12];
    let mut groups = text.split('-');
    lengths.iter().all(|length| {
        groups
            .next()
            .is_some_and(|group| group.len() == *length && is_hex(group))
    }) && groups.next().is_none()
}

fn is_hex(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// `/^pid:\[[0-9]+\]$/`
fn is_pid_namespace(text: &str) -> bool {
    text.strip_prefix("pid:[")
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
}

/// The kernel boot a liveness domain names, in lower case, or `None` when it is not one that
/// [`liveness_domain`] wrote: `/^linux:([0-9a-f-]{36}):pid:\[[0-9]+\]$/i`.
pub(crate) fn boot_of(domain: &str) -> Option<String> {
    let lower = domain.to_ascii_lowercase();
    let rest = lower.strip_prefix("linux:")?;
    let (boot, namespace) = (rest.get(..36)?, rest.get(36..)?);
    let boot_is_named = boot.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-');
    (boot_is_named && is_pid_namespace(namespace.strip_prefix(':')?)).then(|| boot.to_owned())
}

/// Windows' identity of this start and this machine, from the registry: the boot counter `BootId`, which
/// Windows increases on every start, and `MachineGuid`. `None` when either cannot be established, and
/// recovery from an earlier start is then unavailable (#947 review). Not the kernel's boot environment
/// GUID: with it, no lock left by the interrupted start was recovered in the power-cut test.
fn windows_identity() -> Option<&'static (String, String)> {
    static IDENTITY: OnceLock<Option<(String, String)>> = OnceLock::new();
    IDENTITY
        .get_or_init(|| {
            let start = crate::first_run_windows::windows_start().ok()?;
            Some((windows_boot_tag(start.boot_count), start.machine))
        })
        .as_ref()
}

/// The boot counter as a token's name holds it.
pub(crate) fn windows_boot_tag(boot_count: u64) -> String {
    format!("{boot_count:032x}")
}

/// This boot, as 32 hex digits for a token's name, or `None` where none is established: on Linux the kernel
/// boot id of the liveness domain, on Windows the boot counter `BootId` (#947: a power cut during a
/// carryover left the format lock held on every next start, because Windows had no boot identity here and
/// the lock failed closed).
pub(crate) fn boot_tag() -> Option<String> {
    if cfg!(windows) {
        return windows_identity().map(|(boot, _)| boot.clone());
    }
    boot_of(liveness_domain()?).map(|boot| boot.replace('-', ""))
}

/// This machine, for a token's name: 16 hex digits of a digest of its id and the host name, or `None` where
/// there is no id. The id is `/etc/machine-id` on Linux (the systemd machine id) and `MachineGuid` on
/// Windows, both stable across boots. A torn token keeps only its name, and the name is all that can say
/// the holder was this machine.
pub fn machine_tag() -> Option<&'static str> {
    static MACHINE: OnceLock<Option<String>> = OnceLock::new();
    MACHINE
        .get_or_init(|| {
            let id = if cfg!(windows) {
                windows_identity().map(|(_, machine)| machine.clone())
            } else if cfg!(target_os = "linux") {
                let id = fs::sync::read_text("/etc/machine-id").ok()?;
                let id = id.trim();
                (id.len() == 32 && is_hex(id)).then(|| id.to_owned())
            } else {
                None
            };
            id.filter(|id| !id.is_empty())
                .map(|id| machine_tag_of(&id, &os::hostname()))
        })
        .as_deref()
}

pub(crate) fn machine_tag_of(id: &str, hostname: &str) -> String {
    let mut digest = crypto::sha256_hex(format!("{}\n{hostname}", id.to_lowercase()));
    digest.truncate(16);
    digest
}

/// What a lock knows about where it runs. Tests give one of their own, to stand on another machine.
#[derive(Clone, Debug)]
pub(crate) struct Place {
    pub hostname: String,
    pub domain: Option<String>,
    pub boot: Option<String>,
    pub machine: Option<String>,
    pub windows: bool,
}

impl Place {
    pub fn here() -> Self {
        Self {
            hostname: os::hostname(),
            domain: liveness_domain().map(str::to_owned),
            boot: boot_tag(),
            machine: machine_tag().map(str::to_owned),
            windows: cfg!(windows),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_gives_back_its_boot() {
        let boot = "0B5E55ED-0000-4000-8000-000000000103";
        assert_eq!(
            boot_of(&format!("linux:{boot}:pid:[4026531836]")).as_deref(),
            Some("0b5e55ed-0000-4000-8000-000000000103")
        );
        for other in [
            "",
            "darwin:unknown",
            "linux:0b5e55ed:pid:[1]",
            &format!("linux:{boot}"),
            &format!("linux:{boot}:pid:[]"),
            &format!("linux:{boot}:pid:[1]x"),
            &format!("linux:{boot}:net:[1]"),
            &format!("linux:{}é:pid:[1]", &boot[..34]),
        ] {
            assert_eq!(boot_of(other), None, "{other}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_has_a_domain() {
        let domain = liveness_domain().unwrap();
        assert_eq!(boot_tag().unwrap(), boot_of(domain).unwrap().replace('-', ""));
        assert_eq!(boot_tag().unwrap().len(), 32);
    }
}
