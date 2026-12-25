//! Fixed-format parsers. They never retain source text or paths in errors.

use std::fmt;

use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_js::regexp;

use orrery_protocol::host_resources::{ResourceMemory, ResourceReason, ResourceSwap};

/// `SourceError`: a source that was read and cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceError {
    InvalidSource,
    UnsupportedSource,
    ScopeUnverified,
    SourceFailed,
}

impl SourceError {
    pub fn reason(self) -> ResourceReason {
        match self {
            SourceError::InvalidSource => ResourceReason::InvalidSource,
            SourceError::UnsupportedSource => ResourceReason::UnsupportedSource,
            SourceError::ScopeUnverified => ResourceReason::ScopeUnverified,
            SourceError::SourceFailed => ResourceReason::SourceFailed,
        }
    }
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SourceError::InvalidSource => "invalid-source",
            SourceError::UnsupportedSource => "unsupported-source",
            SourceError::ScopeUnverified => "scope-unverified",
            SourceError::SourceFailed => "source-failed",
        })
    }
}

impl std::error::Error for SourceError {}

pub type Parsed<T> = Result<T, SourceError>;
const INVALID: SourceError = SourceError::InvalidSource;

fn trim(text: &str) -> &str {
    orrery_js::string::trim(text)
}

/// `text.trim().split(/\s+/)`
fn words(text: &str) -> Vec<&str> {
    trim(text)
        .split(orrery_js::string::is_space)
        .filter(|word| !word.is_empty())
        .collect()
}

pub fn natural(value: Option<&str>) -> Parsed<i64> {
    let digits = value.filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()));
    // Too many digits for an i64 is past the safe integers too.
    safe(digits.ok_or(INVALID)?.parse().map_err(|_| INVALID)?)
}

pub fn safe(value: i64) -> Parsed<i64> {
    if (0..=MAX_SAFE_INTEGER).contains(&value) {
        Ok(value)
    } else {
        Err(INVALID)
    }
}

/// A sum of safe integers, refused once it is not one itself.
pub fn sum(values: impl IntoIterator<Item = i64>) -> Parsed<i64> {
    let total = values.into_iter().fold(0_i64, i64::saturating_add);
    safe(total)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuCounters {
    pub total: i64,
    pub idle: i64,
    pub logical_cores: i64,
}

pub fn cpu_counters(text: &str) -> Parsed<CpuCounters> {
    let lines: Vec<&str> = trim(text).split('\n').collect();
    let line = lines.iter().find(|line| line.starts_with("cpu ")).ok_or(INVALID)?;
    // guest and guest_nice are already included in user and nice.
    let values: Vec<&str> = words(line).into_iter().skip(1).take(8).collect();
    let values: [&str; 8] = values.try_into().map_err(|_| INVALID)?;
    let mut counts = [0; 8];
    for (count, value) in counts.iter_mut().zip(values) {
        *count = natural(Some(value))?;
    }
    let core = |line: &&&str| regexp!(r"^cpu\d+\s").test(line);
    let logical_cores = lines.iter().filter(core).count() as i64;
    if logical_cores == 0 {
        return Err(INVALID);
    }
    Ok(CpuCounters {
        total: sum(counts)?,
        idle: sum([counts[3], counts[4]])?,
        logical_cores,
    })
}

fn meminfo_value(text: &str, key: &str) -> Parsed<i64> {
    let mut matches = text.split('\n').filter(|line| {
        let rest = line.strip_prefix(key);
        rest.is_some_and(|rest| rest.starts_with(':'))
    });
    let (Some(line), None) = (matches.next(), matches.next()) else {
        return Err(INVALID);
    };
    let found = regexp!(r"^\w+:\s+(\d+) kB$").exec(trim(line));
    let kilobytes = natural(found.as_ref().and_then(|found| found.get(1)))?;
    safe(kilobytes.saturating_mul(1024))
}

pub fn available_memory(text: &str) -> Parsed<ResourceMemory> {
    let total_bytes = meminfo_value(text, "MemTotal")?;
    let available_bytes = meminfo_value(text, "MemAvailable")?;
    let free_bytes = meminfo_value(text, "MemFree")?;
    if free_bytes > total_bytes || available_bytes > total_bytes {
        return Err(INVALID);
    }
    Ok(ResourceMemory {
        total_bytes,
        available_bytes,
        free_bytes: Some(free_bytes),
    })
}

pub fn swap_memory(text: &str) -> Parsed<ResourceSwap> {
    let total_bytes = meminfo_value(text, "SwapTotal")?;
    let free = meminfo_value(text, "SwapFree")?;
    if free > total_bytes {
        return Err(INVALID);
    }
    Ok(ResourceSwap {
        total_bytes,
        used_bytes: total_bytes - free,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapCounters {
    pub input: i64,
    pub output: i64,
}

pub fn swap_counters(text: &str) -> Parsed<SwapCounters> {
    let input = regexp!(r"^pswpin (\d+)$", "m").exec(text);
    let output = regexp!(r"^pswpout (\d+)$", "m").exec(text);
    Ok(SwapCounters {
        input: natural(input.as_ref().and_then(|found| found.get(1)))?,
        output: natural(output.as_ref().and_then(|found| found.get(1)))?,
    })
}

pub fn cpuset_count(text: &str) -> Parsed<i64> {
    let mut ranges = Vec::new();
    for part in trim(text).split(',') {
        let found = regexp!(r"^(\d+)(?:-(\d+))?$").exec(part).ok_or(INVALID)?;
        let start = natural(found.get(1))?;
        let end = natural(found.get(2).or(found.get(1)))?;
        if end < start {
            return Err(INVALID);
        }
        ranges.push((start, end));
    }
    ranges.sort_by_key(|(start, _)| *start);
    if ranges.windows(2).any(|pair| pair[1].0 <= pair[0].1) {
        return Err(INVALID);
    }
    sum(ranges.iter().map(|(start, end)| end - start + 1))
}

/// Cores a `cpu.max` allows, or none for no limit.
pub fn quota(text: &str) -> Parsed<Option<f64>> {
    let fields = words(text);
    let period = natural(fields.get(1).copied())?;
    if period == 0 || fields.len() > 2 {
        return Err(INVALID);
    }
    if fields[0] == "max" {
        return Ok(None);
    }
    let amount = natural(Some(fields[0]))?;
    if amount == 0 {
        return Err(INVALID);
    }
    Ok(Some(amount as f64 / period as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_reserve_adjusted_mem_available_and_validates_malformed_cpu_sets() {
        let text = "MemTotal: 10 kB\nMemAvailable: 1 kB\nMemFree: 2 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB";
        assert_eq!(available_memory(text).unwrap().available_bytes, 1024);
        assert_eq!(swap_memory(text).unwrap().used_bytes, 0);
        assert_eq!(cpuset_count("0-3,6,8-9"), Ok(7));
        for invalid in ["0-3,2", "3-1", "", "0,0", "1,", "-1", "0-9007199254740992"] {
            assert_eq!(cpuset_count(invalid), Err(INVALID), "{invalid}");
        }
        assert_eq!(cpu_counters("cpu 1 2"), Err(INVALID));
        assert_eq!(cpu_counters("cpu 1 2 3 4 5 6 7 8"), Err(INVALID));
    }

    #[test]
    fn counts_no_guest_time_twice() {
        let text = "cpu  1 2 3 4 5 6 7 8 90 91\ncpu0 1 2 3 4 5 6 7 8 90 91\ncpu1 0 0 0 0 0 0 0 0 0 0\n";
        let counters = CpuCounters {
            total: 36,
            idle: 9,
            logical_cores: 2,
        };
        assert_eq!(cpu_counters(text), Ok(counters));
    }

    #[test]
    fn refuses_doubled_missing_or_oversized_fields() {
        for text in [
            "MemTotal: 1 kB\nMemTotal: 1 kB\nMemAvailable: 1 kB\nMemFree: 1 kB",
            "MemTotal: 1 kB\nMemAvailable: 2 kB\nMemFree: 1 kB",
            "MemTotal: 1 MB\nMemAvailable: 1 kB\nMemFree: 1 kB",
            "MemTotal: 9007199254740991 kB\nMemAvailable: 1 kB\nMemFree: 1 kB",
            "MemTotalX: 1 kB",
        ] {
            assert_eq!(available_memory(text), Err(INVALID), "{text}");
        }
        assert_eq!(swap_counters("pswpin 1\n"), Err(INVALID));
        assert_eq!(
            swap_counters("a 1\npswpin 10\npswpout 20\n"),
            Ok(SwapCounters { input: 10, output: 20 })
        );
    }

    #[test]
    fn reads_a_quota_in_cores() {
        assert_eq!(quota("150000 100000\n"), Ok(Some(1.5)));
        assert_eq!(quota("max 100000"), Ok(None));
        for invalid in ["", "max", "0 100000", "1 0", "1 2 3", "x 1"] {
            assert_eq!(quota(invalid), Err(INVALID), "{invalid}");
        }
    }
}
