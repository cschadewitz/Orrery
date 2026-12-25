//! Stand-ins for `orrery_sys::{file_lock, durable_file}`, which STORAGE is porting. Same names and
//! the signatures asked of it; remove this file when they land. The lock excludes and times out as
//! the real one does; it does not beat, and does not judge other machines' or boots' holders.

pub(crate) mod file_lock {
    use std::rc::Rc;
    use std::time::Duration;

    use orrery_base::{ErrorCode, OrreryError, Result, json, node_path};

    use crate::files;

    #[derive(Clone, Debug)]
    pub struct LockHolder {
        pub pid: i64,
        pub at: i64,
    }

    #[derive(Clone, Default)]
    pub struct FileLockOptions {
        pub timeout_ms: Option<u64>,
        pub on_broken: Option<Rc<dyn Fn(&LockHolder)>>,
    }

    pub struct HeldLock {
        path: String,
        token: String,
    }

    impl HeldLock {
        pub async fn still_held(&self) -> Result<()> {
            match files::stat(&self.token).await? {
                Some(_) => Ok(()),
                None => Err(OrreryError::new(
                    ErrorCode::StoreLockLost,
                    format!("lock {} is no longer held by this writer", self.path),
                )
                .with_details(json!({ "path": self.path }))),
            }
        }
    }

    pub async fn with_file_lock<T>(
        path: &str,
        options: &FileLockOptions,
        work: impl AsyncFnOnce(&HeldLock) -> Result<T>,
    ) -> Result<T> {
        let timeout = options.timeout_ms.unwrap_or(60_000);
        let started = std::time::Instant::now();
        loop {
            match std::fs::create_dir(path) {
                Ok(()) => break,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return orrery_base::NodeResult::node(Err(error), "mkdir", path),
            }
            if let Some(holder) = dead_owner(path) {
                if let Some(broken) = &options.on_broken {
                    broken(&holder);
                }
                continue;
            }
            if started.elapsed() >= Duration::from_millis(timeout) {
                return Err(OrreryError::new(
                    ErrorCode::StoreLockTimeout,
                    format!("lock {path} still held after {timeout}ms"),
                )
                .with_details(json!({ "path": path, "timeoutMs": timeout })));
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let pid = std::process::id();
        let token = node_path::join(&[path, &format!("owner.{pid}.0.json")]);
        let holder = json!({ "pid": pid, "at": orrery_js::date::now() });
        files::write_file(&token, orrery_js::json::stringify(&holder).into_bytes()).await?;
        let held = HeldLock {
            path: path.to_owned(),
            token,
        };
        let result = work(&held).await;
        files::unlink(&held.token).await?;
        orrery_base::NodeResult::node(std::fs::remove_dir(path), "rmdir", path)?;
        result
    }

    fn dead_owner(path: &str) -> Option<LockHolder> {
        let mut names = std::fs::read_dir(path).ok()?;
        let token = names.next()?.ok()?.path();
        let raw = orrery_js::json::parse(&std::fs::read_to_string(&token).ok()?).ok()?;
        let (pid, at) = (raw["pid"].as_i64()?, raw["at"].as_i64()?);
        if std::path::Path::new(&format!("/proc/{pid}")).exists() {
            return None;
        }
        std::fs::remove_file(token).ok()?;
        std::fs::remove_dir(path).ok()?;
        Some(LockHolder { pid, at })
    }
}

pub(crate) mod durable_file {
    use orrery_base::{NodeResult as _, Result};

    use crate::files::blocking;

    pub async fn replace_file(from: &str, to: &str) -> Result<()> {
        let (from, to) = (from.to_owned(), to.to_owned());
        blocking(move || std::fs::rename(&from, &to).node_to("rename", &from, &to)).await
    }
}
