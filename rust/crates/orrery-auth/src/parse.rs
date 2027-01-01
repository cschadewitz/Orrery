//! Reading JSON as strictly as the Zod schemas do.

use serde::{Deserialize, Deserializer};

/// For an optional field: absent is `None`, and `null` is refused, as `.optional()` refuses it. A
/// grant or a limit that is `null` must never read as one that is not there.
///
/// ```ignore
/// #[serde(default, deserialize_with = "present")]
/// ```
pub(crate) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}
