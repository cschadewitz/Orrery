//! Fixed native source adapters; raw paths and errors stay inside the collector.

use std::rc::Rc;

use async_trait::async_trait;

use super::native_io::{NativeIoCode, NativeIoError, NativeResourceIo};
use super::parsers::{CpuCounters, SourceError, cpuset_count, natural, quota};
use orrery_protocol::host_resources::{
    CgroupScope, ResourceCpuLimit, ResourceMemory, ResourceMemoryLimit, ResourceReason, StorageBacking,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageReading {
    pub total_bytes: i64,
    pub available_bytes: i64,
    pub device: String,
    pub backing: StorageBacking,
}

type CgroupResult<T> = Result<T, ResourceReason>;

#[derive(Clone, Debug, PartialEq)]
pub struct CgroupReading {
    pub cpu: CgroupResult<ResourceCpuLimit>,
    pub memory: CgroupResult<ResourceMemoryLimit>,
}

/// Why a source could not be read. It carries no path and no text of the system's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceFailure {
    Source(SourceError),
    Native(NativeIoError),
    /// Anything else.
    Other,
}

impl From<SourceError> for SourceFailure {
    fn from(error: SourceError) -> Self {
        SourceFailure::Source(error)
    }
}
impl From<NativeIoError> for SourceFailure {
    fn from(error: NativeIoError) -> Self {
        SourceFailure::Native(error)
    }
}

impl SourceFailure {
    fn missing(self) -> bool {
        matches!(self, SourceFailure::Native(error) if error.code == NativeIoCode::Enoent)
    }
}

pub fn failure_reason(error: SourceFailure) -> ResourceReason {
    match error {
        SourceFailure::Source(error) => error.reason(),
        SourceFailure::Native(error) => error.reason(),
        SourceFailure::Other => ResourceReason::SourceFailed,
    }
}

pub type Reading<T> = Result<T, SourceFailure>;

/// Reads one fixed file as text.
#[async_trait(?Send)]
pub trait ReadText {
    async fn read(&self, path: &str) -> Reading<String>;
}

#[async_trait(?Send)]
pub trait HostResourceSources: ReadText {
    /// `process.platform`
    fn platform(&self) -> &str;
    fn close(&self) {}
    async fn page_size(&self) -> Reading<i64>;
    async fn cgroup(&self) -> Reading<CgroupReading>;
    async fn storage(&self, path: &str) -> Reading<StorageReading>;
    /// CPU and memory where there is no `/proc`: read on Windows and macOS only (#1819).
    fn os(&self) -> Option<Rc<dyn OsSources>> {
        None
    }
}

/// What the system itself says of the whole machine (#1819).
#[async_trait(?Send)]
pub trait OsSources {
    async fn cpu(&self) -> Reading<CpuCounters>;
    async fn memory(&self) -> Reading<ResourceMemory>;
}

/// No process spawning: AT_PAGESZ is supplied by the kernel to this process.
fn auxv_page_size(bytes: &[u8]) -> Reading<i64> {
    const WORD: usize = size_of::<usize>();
    const AT_NULL: usize = 0;
    const AT_PAGESZ: usize = 6;
    let (words, _) = bytes.as_chunks::<WORD>();
    for [key, value] in words.as_chunks().0 {
        match usize::from_ne_bytes(*key) {
            AT_NULL => break,
            AT_PAGESZ => {
                let value = usize::from_ne_bytes(*value);
                if !(512..=1_048_576).contains(&value) || !value.is_power_of_two() {
                    return Err(SourceError::InvalidSource.into());
                }
                return Ok(value as i64);
            }
            _ => {}
        }
    }
    Err(SourceError::UnsupportedSource.into())
}

const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// Only the daemon's own cgroup and at most eight visible ancestors are read.
pub async fn read_cgroup(source: &(impl ReadText + ?Sized)) -> Reading<CgroupReading> {
    let unverified = SourceFailure::from(SourceError::ScopeUnverified);
    let membership = source.read("/proc/self/cgroup").await?;
    let membership = orrery_js::string::trim(&membership);
    let Some(path) = membership.strip_prefix("0::").filter(|path| {
        // One line, the v2 hierarchy's own.
        path.starts_with('/') && !path.contains('\n')
    }) else {
        return Err(SourceError::UnsupportedSource.into());
    };
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let plain = |part: &&str| *part != "." && *part != ".." && is_plain_name(part);
    if path.contains('\\') || !parts.iter().all(plain) {
        return Err(unverified);
    }
    if parts.is_empty() || parts.len() > 8 {
        return Err(unverified);
    }
    let mountinfo = source.read("/proc/self/mountinfo").await?;
    let mut mounts = mountinfo.split('\n').filter(|line| line.contains(" - cgroup2 "));
    let (Some(mount), None) = (mounts.next(), mounts.next()) else {
        return Err(unverified);
    };
    let mut fields = mount.split(' ').skip(3);
    // A subtree mount hides ancestor restrictions. A namespace-root membership cannot
    // establish whether parents are hidden. Both remain explicitly unverified.
    if fields.next() != Some("/") || fields.next() != Some(CGROUP_ROOT) {
        return Err(unverified);
    }
    let roots: Vec<String> = (0..=parts.len())
        .rev()
        .map(|depth| match depth {
            0 => CGROUP_ROOT.to_owned(),
            depth => format!("{CGROUP_ROOT}/{}", parts[..depth].join("/")),
        })
        .collect();
    // Discovery above is shared and fail-closed. Controller failures below affect
    // only their own metric; absent files never imply unlimited capacity.
    let capture = |error: SourceFailure| {
        if error.missing() {
            ResourceReason::UnsupportedSource
        } else {
            failure_reason(error)
        }
    };
    Ok(CgroupReading {
        cpu: cgroup_cpu(source, &roots).await.map_err(capture),
        memory: cgroup_memory(source, &roots).await.map_err(capture),
    })
}

/// `/^[\w.@:-]+$/`
pub(super) fn is_plain_name(part: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_.@:-".contains(&byte);
    !part.is_empty() && part.bytes().all(plain)
}

/// Namespace roots may expose controls. Only ENOENT permits their absence.
async fn optional_root(source: &(impl ReadText + ?Sized), root: &str, name: &str) -> Reading<Option<String>> {
    match source.read(&format!("{root}/{name}")).await {
        Ok(text) => Ok(Some(text)),
        Err(error) if root == CGROUP_ROOT && error.missing() => Ok(None),
        Err(error) => Err(error),
    }
}

async fn cgroup_cpu(source: &(impl ReadText + ?Sized), roots: &[String]) -> Reading<ResourceCpuLimit> {
    let mut quota_cores: Option<f64> = None;
    let mut cpuset_cores = orrery_js::number::MAX_SAFE_INTEGER;
    for root in roots {
        let cpuset = source.read(&format!("{root}/cpuset.cpus.effective")).await?;
        cpuset_cores = cpuset_cores.min(cpuset_count(&cpuset)?);
        let Some(cpu_max) = optional_root(source, root, "cpu.max").await? else {
            continue;
        };
        if let Some(own) = quota(&cpu_max)? {
            quota_cores = Some(quota_cores.unwrap_or(own).min(own));
        }
    }
    let cpuset = cpuset_cores as f64;
    Ok(ResourceCpuLimit {
        effective_cores: cpuset.min(quota_cores.unwrap_or(cpuset)),
        quota_cores,
        cpuset_cores,
        scope: CgroupScope::VisibleCgroupHierarchy,
    })
}

async fn cgroup_memory(source: &(impl ReadText + ?Sized), roots: &[String]) -> Reading<ResourceMemoryLimit> {
    let mut limit_bytes: Option<i64> = None;
    let mut headroom_bytes: Option<i64> = None;
    let mut current_bytes = 0;
    for (at, root) in roots.iter().enumerate() {
        let max = optional_root(source, root, "memory.max").await?;
        let current = optional_root(source, root, "memory.current").await?;
        let (max, current) = match (max, current) {
            (None, None) => continue,
            (Some(max), Some(current)) => (max, current),
            _ => return Err(SourceError::ScopeUnverified.into()),
        };
        let max = orrery_js::string::trim(&max);
        let current = natural(Some(orrery_js::string::trim(&current)))?;
        if at == 0 {
            current_bytes = current;
        }
        if max != "max" {
            let limit = natural(Some(max))?;
            limit_bytes = Some(limit_bytes.unwrap_or(limit).min(limit));
            headroom_bytes = Some(headroom_bytes.unwrap_or(limit).min((limit - current).max(0)));
        }
    }
    Ok(ResourceMemoryLimit {
        limit_bytes,
        current_bytes,
        headroom_bytes,
        scope: CgroupScope::VisibleCgroupHierarchy,
    })
}

/// `process.platform` of this build.
pub(crate) fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// The real sources, read through the isolated worker.
pub struct NodeHostResourceSources {
    io: Rc<dyn NativeResourceIo>,
}

pub fn node_host_resource_sources(io: Rc<dyn NativeResourceIo>) -> NodeHostResourceSources {
    NodeHostResourceSources { io }
}

#[async_trait(?Send)]
impl ReadText for NodeHostResourceSources {
    async fn read(&self, path: &str) -> Reading<String> {
        Ok(orrery_js::buffer::to_utf8(&self.io.read(path).await?))
    }
}

#[async_trait(?Send)]
impl HostResourceSources for NodeHostResourceSources {
    fn platform(&self) -> &str {
        node_platform()
    }
    fn close(&self) {
        self.io.close();
    }
    async fn page_size(&self) -> Reading<i64> {
        auxv_page_size(&self.io.read("/proc/self/auxv").await?)
    }
    async fn cgroup(&self) -> Reading<CgroupReading> {
        read_cgroup(self).await
    }
    async fn storage(&self, path: &str) -> Reading<StorageReading> {
        Ok(self.io.storage(path).await?)
    }
    fn os(&self) -> Option<Rc<dyn OsSources>> {
        Some(Rc::new(NodeOs(self.io.clone())))
    }
}

struct NodeOs(Rc<dyn NativeResourceIo>);

#[async_trait(?Send)]
impl OsSources for NodeOs {
    async fn cpu(&self) -> Reading<CpuCounters> {
        Ok(self.0.cpu().await?)
    }
    async fn memory(&self) -> Reading<ResourceMemory> {
        Ok(self.0.memory().await?)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::testing::run;

    fn auxv(words: &[usize]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }

    /// The byte port, with one answer for every read. It measures no storage.
    struct FakeIo {
        bytes: Vec<u8>,
        asked: RefCell<Vec<String>>,
    }

    #[async_trait(?Send)]
    impl NativeResourceIo for FakeIo {
        async fn read(&self, path: &str) -> Result<Vec<u8>, NativeIoError> {
            self.asked.borrow_mut().push(path.to_owned());
            Ok(self.bytes.clone())
        }
        async fn storage(&self, _: &str) -> Result<StorageReading, NativeIoError> {
            unreachable!()
        }
        async fn cpu(&self) -> Result<CpuCounters, NativeIoError> {
            unreachable!()
        }
        async fn memory(&self) -> Result<ResourceMemory, NativeIoError> {
            unreachable!()
        }
        fn close(&self) {}
    }

    #[test]
    fn gets_at_pagesz_through_the_injected_byte_port_without_native_reads_on_the_callers_thread() {
        run(async {
            let io = Rc::new(FakeIo {
                bytes: auxv(&[6, 8192, 0, 0]),
                asked: RefCell::default(),
            });
            let sources = node_host_resource_sources(io.clone());
            assert_eq!(sources.page_size().await, Ok(8192));
            assert_eq!(*io.asked.borrow(), ["/proc/self/auxv"]);
        });
    }

    #[test]
    fn gets_at_pagesz_from_the_auxiliary_vector() {
        assert_eq!(auxv_page_size(&auxv(&[33, 1, 6, 8192, 0, 0])), Ok(8192));
        let invalid = Err(SourceError::InvalidSource.into());
        for size in [0, 256, 4097, 2_097_152] {
            assert_eq!(auxv_page_size(&auxv(&[6, size, 0, 0])), invalid, "{size}");
        }
        let unsupported = Err(SourceError::UnsupportedSource.into());
        for words in [&[][..], &[0, 0, 6, 4096], &[33, 1], &[6]] {
            assert_eq!(auxv_page_size(&auxv(words)), unsupported, "{words:?}");
        }
    }
}
