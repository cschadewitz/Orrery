//! Reads an answer as the API documents it. What the TypeScript writes as Zod schemas: the fields
//! are checked in the order they are asked for, and the first one that does not match names itself.

use orrery_base::Json;
use orrery_js::{number, regexp, string};
use std::collections::HashSet;

/// Where the answer does not match: `head.sha`, `0.user.id`, or nothing for the body itself.
pub type Mismatch = String;
pub type Read<T> = Result<T, Mismatch>;

/// One value of the answer, and where it is.
#[derive(Clone)]
pub struct Wire<'a> {
    value: Option<&'a Json>,
    path: String,
}

impl<'a> Wire<'a> {
    pub fn body(value: Option<&'a Json>) -> Self {
        Wire {
            value,
            path: String::new(),
        }
    }

    fn mismatch<T>(&self) -> Read<T> {
        Err(self.path.clone())
    }

    fn at(&self, key: &str, value: Option<&'a Json>) -> Wire<'a> {
        let path = if self.path.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.path)
        };
        Wire { value, path }
    }

    pub fn object(&self) -> Read<Self> {
        match self.value {
            Some(Json::Object(_)) => Ok(self.clone()),
            _ => self.mismatch(),
        }
    }

    pub fn field(&self, key: &str) -> Self {
        self.at(key, self.value.and_then(|value| value.get(key)))
    }

    pub fn list<T>(&self, item: impl Fn(&Self) -> Read<T>) -> Read<Vec<T>> {
        let Some(Json::Array(items)) = self.value else {
            return self.mismatch();
        };
        items
            .iter()
            .enumerate()
            .map(|(index, value)| item(&self.at(&index.to_string(), Some(value))))
            .collect()
    }

    /// `.nullable()`.
    pub fn nullable<T>(&self, read: impl FnOnce(&Self) -> Read<T>) -> Read<Option<T>> {
        match self.value {
            Some(Json::Null) => Ok(None),
            _ => read(self).map(Some),
        }
    }

    /// `.optional()`.
    pub fn optional<T>(&self, read: impl FnOnce(&Self) -> Read<T>) -> Read<Option<T>> {
        match self.value {
            None => Ok(None),
            Some(_) => read(self).map(Some),
        }
    }

    pub fn bool(&self) -> Read<bool> {
        self.value.and_then(Json::as_bool).map_or_else(|| self.mismatch(), Ok)
    }

    /// A string of `min` to `max` characters.
    pub fn text(&self, min: usize, max: usize) -> Read<String> {
        match self.value {
            Some(Json::String(text)) if (min..=max).contains(&string::code_point_len(text)) => Ok(text.clone()),
            _ => self.mismatch(),
        }
    }

    /// One of the strings `read` knows.
    pub fn one_of<T>(&self, read: impl FnOnce(&str) -> Option<T>) -> Read<T> {
        self.value
            .and_then(Json::as_str)
            .and_then(read)
            .map_or_else(|| self.mismatch(), Ok)
    }

    /// An integer JavaScript holds exactly.
    pub fn int(&self) -> Read<i64> {
        match self.value.and_then(Json::as_f64) {
            Some(n) if number::is_safe_integer(n) => Ok(n as i64),
            _ => self.mismatch(),
        }
    }

    /// A provider's numeric id.
    pub fn id(&self) -> Read<i64> {
        self.int().and_then(|n| if n > 0 { Ok(n) } else { self.mismatch() })
    }

    /// A full git object id.
    pub fn object_id(&self) -> Read<String> {
        self.pattern(regexp!("^(?:[0-9a-f]{40}|[0-9a-f]{64})$"))
    }

    /// `z.string().datetime({ offset: true })`.
    pub fn time(&self) -> Read<String> {
        self.pattern(regexp!(
            r"^(?:(?:\d\d[2468][048]|\d\d[13579][26]|\d\d0[48]|[02468][048]00|[13579][26]00)-02-29|\d{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12]\d|3[01])|(?:0[469]|11)-(?:0[1-9]|[12]\d|30)|(?:02)-(?:0[1-9]|1\d|2[0-8])))T(?:(?:[01]\d|2[0-3]):[0-5]\d:[0-5]\d(?:\.\d+)?(?:Z|([+-](?:[01]\d|2[0-3]):[0-5]\d)))$"
        ))
    }

    fn pattern(&self, pattern: &orrery_js::regexp::RegExp) -> Read<String> {
        match self.value {
            Some(Json::String(text)) if pattern.test(text) => Ok(text.clone()),
            _ => self.mismatch(),
        }
    }
}

/// A set that says whether it has seen a page before.
#[derive(Default)]
pub struct Seen(HashSet<String>);

impl Seen {
    pub fn again(&mut self, url: &str) -> bool {
        !self.0.insert(url.to_owned())
    }
}
