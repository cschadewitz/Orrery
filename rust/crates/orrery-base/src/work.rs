//! Callbacks for object-safe traits: `withLock<T>(run: () => Promise<T>): Promise<T>`.

use std::future::Future;
use std::pin::Pin;

use crate::error::{OrreryError, Result};

pub type LocalBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// `() => Promise<void>`, called at most once. A trait method takes this; [`carry`] gives it a
/// result of any type.
pub type Work<'a> = Box<dyn FnOnce() -> LocalBoxFuture<'a, Result<()>> + 'a>;

/// Hand `work` to `through` as a [`Work`] and return what `work` returned:
///
/// ```
/// # use orrery_base::{carry, Result, Work};
/// #[async_trait::async_trait(?Send)]
/// trait Leases {
///     async fn with_ownership(&self, write: Work<'_>) -> Result<()>;
/// }
/// async fn with_ownership<T>(leases: &dyn Leases, write: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
///     carry(write, async |write| leases.with_ownership(write).await).await
/// }
/// ```
///
/// `through` runs the work or fails. If it succeeds without running it, that is a bug in the
/// trait's implementation, and it is reported as an error.
pub async fn carry<T>(
    work: impl AsyncFnOnce() -> Result<T>,
    through: impl AsyncFnOnce(Work<'_>) -> Result<()>,
) -> Result<T> {
    let mut value = None;
    let slot = &mut value;
    through(Box::new(move || {
        Box::pin(async move {
            *slot = Some(work().await?);
            Ok(())
        })
    }))
    .await?;
    value.ok_or_else(|| OrreryError::plain("the work was reported as done but never ran"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error_code::ErrorCode;

    async fn locked(work: Work<'_>, log: &std::cell::RefCell<Vec<&'static str>>) -> Result<()> {
        log.borrow_mut().push("lock");
        let result = work().await;
        log.borrow_mut().push("unlock");
        result
    }

    #[tokio::test]
    async fn carries_a_result_out_and_passes_an_error_on() {
        let log = std::cell::RefCell::new(Vec::new());
        let borrowed = String::from("value");
        let value = carry(async || Ok(borrowed.as_str()), async |work| locked(work, &log).await).await;
        assert_eq!(value.unwrap(), "value");
        let failed: Result<u8> = carry(
            async || Err(OrreryError::new(ErrorCode::RunLeased, "lost")),
            async |work| locked(work, &log).await,
        )
        .await;
        assert!(failed.unwrap_err().is(ErrorCode::RunLeased));
        assert_eq!(*log.borrow(), ["lock", "unlock", "lock", "unlock"]);
        assert!(carry(async || Ok(1), async |_| Ok(())).await.is_err());
    }
}
