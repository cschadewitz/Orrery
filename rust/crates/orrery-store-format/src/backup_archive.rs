//! The Windows store-format backup (#910): a whole-store copy written as one ZIP archive (stored,
//! not compressed) INTO a backup slot file that already existed before Windows last started.
//!
//! Why a slot: Windows offers no documented way for an unelevated process to make a new directory
//! entry (a created or renamed file) durable before a later one. What it does document is that
//! FlushFileBuffers writes a file's buffered data to the device before returning, and
//! [`File::sync`](orrery_sys::fs::sync::File::sync) is FlushFileBuffers there. A file that survived
//! a restart has a directory entry that is on disk already; each slot records its own file ID and
//! the Windows BootId it was created in, so that is checked, not assumed. The backup goes into such
//! a file, rewritten in place and flushed, and its manifest names the conversion and the slot. The
//! marker that changes the store's format is not even created until that flush has returned. The
//! marker itself is a new directory entry and may still be lost to a power cut; the archive is then
//! the durable record of the conversion ([`store_format_carryover`](crate::store_format_carryover)).
//!
//! ZIP, a format Windows itself can read and check (`Expand-Archive`). Extracting one by hand is not
//! a supported restore: it keeps the bytes but not the access rules that keep the store's private
//! records to the user (#947). ZIP64 fields are written only when a size, offset or count needs them.

use std::collections::HashMap;

use crc32fast::Hasher;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use orrery_base::{OrreryError, Result, node_path};
use orrery_js::buffer;
use orrery_store::EntryKind;
use orrery_sys::SysResult;
use orrery_sys::fs::sync::{self, File};
use orrery_sys::fs::{self, OpenFlags};
use sha2::{Digest as _, Sha256};

#[derive(Clone, Debug)]
pub struct ArchiveEntry {
    /// Relative path inside the store, `/`-separated.
    pub path: String,
    pub kind: EntryKind,
    /// A `Date`: milliseconds since 1970.
    pub mtime: Option<i64>,
}

struct Written {
    name: Vec<u8>,
    dir: bool,
    crc: u32,
    size: u64,
    offset: u64,
    stamp: DosTime,
}

const MAX32: u64 = 0xffff_ffff;
const MAX16: u64 = 0xffff;
const CHUNK: usize = 1 << 16;

const LOCAL_HEADER: u32 = 0x0403_4b50;
const CENTRAL_HEADER: u32 = 0x0201_4b50;
const END_RECORD: u32 = 0x0605_4b50;
const ZIP64_END_RECORD: u32 = 0x0606_4b50;
const ZIP64_LOCATOR: u32 = 0x0706_4b50;

#[derive(Clone, Copy)]
struct DosTime {
    time: u16,
    date: u16,
}

/// A time as MS-DOS keeps it: local, from 1980, in steps of two seconds.
fn dos_time(mtime: Option<i64>) -> DosTime {
    let local = mtime
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .map(|at| at.to_zoned_datetime(TimeZone::system()).datetime())
        .filter(|local| local.year() >= 1980);
    let Some(local) = local else {
        return DosTime {
            time: 0,
            date: 1 << 5 | 1,
        };
    };
    // Each part is in the range its bits have, but for a year after 2107, whose high bits go.
    let time = i32::from(local.hour()) << 11 | i32::from(local.minute()) << 5 | (i32::from(local.second()) / 2);
    let date = (i32::from(local.year()) - 1980) << 9 | i32::from(local.month()) << 5 | i32::from(local.day());
    DosTime {
        time: time as u16,
        date: date as u16,
    }
}

/// Reads `file` to its end, a piece at a time.
fn each_chunk(file: &File, mut take: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let mut buffer = vec![0; CHUNK];
    loop {
        let read = file.read(&mut buffer, None)?;
        if read == 0 {
            return Ok(());
        }
        take(&buffer[..read])?;
    }
}

fn crc_of(path: &str) -> Result<(u32, u64)> {
    let file = sync::open(path, OpenFlags::R)?;
    let (mut crc, mut size) = (Hasher::new(), 0);
    each_chunk(&file, |chunk| {
        crc.update(chunk);
        size += chunk.len() as u64;
        Ok(())
    })?;
    file.close()?;
    Ok((crc.finalize(), size))
}

struct Writer<'a> {
    file: &'a File,
    position: u64,
}

impl Writer<'_> {
    fn write(&mut self, bytes: &[u8]) -> SysResult<()> {
        let mut left = bytes;
        while !left.is_empty() {
            let written = self.file.write(left, Some(self.position))?;
            left = &left[written..];
            self.position += written as u64;
        }
        Ok(())
    }
}

/// A record's fields, one after the other, little-endian.
#[derive(Default)]
struct Fields(Vec<u8>);

impl Fields {
    fn u16(&mut self, value: u16) -> &mut Self {
        self.0.extend(value.to_le_bytes());
        self
    }

    fn u32(&mut self, value: u32) -> &mut Self {
        self.0.extend(value.to_le_bytes());
        self
    }

    fn u64(&mut self, value: u64) -> &mut Self {
        self.0.extend(value.to_le_bytes());
        self
    }

    /// A 32-bit field, or the mark that says the ZIP64 field has the value.
    fn capped(&mut self, value: u64) -> &mut Self {
        self.u32(u32::try_from(value).unwrap_or(u32::MAX))
    }

    fn stamp(&mut self, stamp: DosTime) -> &mut Self {
        self.u16(stamp.time).u16(stamp.date)
    }
}

fn zip64_extra(values: &[u64]) -> Vec<u8> {
    let mut extra = Fields::default();
    if !values.is_empty() {
        extra.u16(0x0001).u16(8 * values.len() as u16);
        for value in values {
            extra.u64(*value);
        }
    }
    extra.0
}

/// A name's length. Node refuses to write one that does not fit its field.
fn field_length(bytes: &[u8]) -> Result<u16> {
    u16::try_from(bytes.len()).map_err(|_| {
        OrreryError::plain(format!(
            "The value of \"value\" is out of range. It must be >= 0 and <= 65535. Received {}",
            bytes.len()
        ))
    })
}

fn add_entry(out: &mut Writer<'_>, source_root: &str, entry: &ArchiveEntry) -> Result<Written> {
    let dir = entry.kind == EntryKind::Dir;
    let source = node_path::join(&[source_root, &entry.path]);
    let name = format!("{}{}", entry.path, if dir { "/" } else { "" }).into_bytes();
    let stamp = dos_time(entry.mtime);
    let (crc, size) = if dir { (0, 0) } else { crc_of(&source)? };
    let offset = out.position;
    let big = size >= MAX32;
    let extra = if big { zip64_extra(&[size, size]) } else { Vec::new() };
    let mut local = Fields::default();
    local
        .u32(LOCAL_HEADER)
        .u16(if big { 45 } else { 20 })
        .u16(0x0800) // UTF-8 names
        .u16(0) // stored
        .stamp(stamp)
        .u32(crc)
        .capped(size)
        .capped(size)
        .u16(field_length(&name)?)
        .u16(extra.len() as u16);
    local.0.extend(&name);
    local.0.extend(&extra);
    out.write(&local.0)?;
    if !dir {
        let input = sync::open(&source, OpenFlags::R)?;
        let (mut check, mut copied) = (Hasher::new(), 0);
        each_chunk(&input, |chunk| {
            check.update(chunk);
            copied += chunk.len() as u64;
            Ok(out.write(chunk)?)
        })?;
        if copied != size || check.finalize() != crc {
            return Err(OrreryError::plain(format!("{source} changed while it was archived")));
        }
        input.close()?;
    }
    Ok(Written {
        name,
        dir,
        crc,
        size,
        offset,
        stamp,
    })
}

fn central_entry(written: &Written) -> Result<Vec<u8>> {
    let mut values = Vec::new();
    if written.size >= MAX32 {
        values.extend([written.size, written.size]);
    }
    if written.offset >= MAX32 {
        values.push(written.offset);
    }
    let extra = zip64_extra(&values);
    let mut head = Fields::default();
    head.u32(CENTRAL_HEADER)
        .u16(45) // made by: MS-DOS attributes, spec 4.5
        .u16(if values.is_empty() { 20 } else { 45 })
        .u16(0x0800)
        .u16(0)
        .stamp(written.stamp)
        .u32(written.crc)
        .capped(written.size)
        .capped(written.size)
        .u16(field_length(&written.name)?)
        .u16(extra.len() as u16)
        .u16(0)
        .u16(0)
        .u16(0)
        .u32(if written.dir { 0x10 } else { 0x20 })
        .capped(written.offset);
    head.0.extend(&written.name);
    head.0.extend(extra);
    Ok(head.0)
}

fn write_archive(file: &File, source_root: &str, entries: &[ArchiveEntry]) -> Result<()> {
    let mut out = Writer { file, position: 0 };
    let mut written = Vec::with_capacity(entries.len());
    for entry in entries {
        written.push(add_entry(&mut out, source_root, entry)?);
    }
    let central_start = out.position;
    for entry in &written {
        out.write(&central_entry(entry)?)?;
    }
    let central_size = out.position - central_start;
    let count = written.len() as u64;
    let mut end = Fields::default();
    if count >= MAX16 || central_start >= MAX32 || central_size >= MAX32 {
        let zip64_end = out.position;
        end.u32(ZIP64_END_RECORD)
            .u64(44)
            .u16(45)
            .u16(45)
            .u32(0)
            .u32(0)
            .u64(count)
            .u64(count)
            .u64(central_size)
            .u64(central_start);
        end.u32(ZIP64_LOCATOR).u32(0).u64(zip64_end).u32(1);
    }
    let entries = u16::try_from(count).unwrap_or(u16::MAX);
    end.u32(END_RECORD)
        .u32(0)
        .u16(entries)
        .u16(entries)
        .capped(central_size)
        .capped(central_start)
        .u16(0);
    out.write(&end.0)?;
    file.truncate(out.position)?;
    // FlushFileBuffers on Windows: the archive's data and the file's new length are on the device
    // when this returns.
    Ok(file.sync()?)
}

/// Write `entries` (taken from `source_root`) as a stored ZIP archive over the existing file at
/// `slot`, from offset 0, truncated to its new length and flushed before this returns. The slot is
/// never created or renamed here.
pub async fn write_archive_slot(slot: &str, source_root: &str, entries: Vec<ArchiveEntry>) -> Result<()> {
    let (slot, source_root) = (slot.to_owned(), source_root.to_owned());
    fs::blocking(move || {
        // "r+": the slot must already exist; it is rewritten in place, never replaced.
        let file = sync::open(&slot, OpenFlags::R_PLUS)?;
        let written = write_archive(&file, &source_root, &entries);
        file.close()?;
        written
    })
    .await
}

/// The archive's own bytes prove it damaged or incomplete: a missing or wrong record, a short entry,
/// a failed checksum. Never an error from reading the file (I/O, permissions), which says nothing
/// about what is in it (#947 review). Attached to the error that says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArchiveDamaged;

fn damaged(message: impl AsRef<str>) -> OrreryError {
    OrreryError::plain(message).attach(ArchiveDamaged)
}

/// What reading past the end of a `Buffer` throws, which is not [`ArchiveDamaged`].
fn out_of_range() -> OrreryError {
    OrreryError::plain("Attempt to access memory outside buffer bounds")
}

#[derive(Clone, Debug, Default)]
pub struct ArchiveListing {
    /// path → sha256 of the stored bytes (`""` for directories, named with a trailing `/`).
    pub entries: HashMap<String, String>,
    /// The bytes of the entries named in `keep` (each at most 64 KiB).
    pub texts: HashMap<String, Vec<u8>>,
}

const KEPT_LIMIT: u64 = 1 << 16;

/// What reading an archive needs of a file; the tests have one that reads short.
pub(crate) trait ArchiveSource {
    fn size(&self) -> SysResult<u64>;
    fn read(&self, buffer: &mut [u8], position: u64) -> SysResult<usize>;
}

impl ArchiveSource for File {
    fn size(&self) -> SysResult<u64> {
        Ok(self.stat()?.size)
    }

    fn read(&self, buffer: &mut [u8], position: u64) -> SysResult<usize> {
        File::read(self, buffer, Some(position))
    }
}

struct Reader<'a, S> {
    source: &'a S,
    size: u64,
}

impl<S: ArchiveSource> Reader<'_, S> {
    /// Fill `buffer` from `position`. A read may return fewer bytes than asked without reaching the
    /// end, so positive counts are accumulated. Only a range past the file's size is proven absent
    /// ([`ArchiveDamaged`]); a read that stops short inside it says nothing about the archive and is
    /// a plain error (#947 review).
    fn fill(&self, buffer: &mut [u8], position: i128, what: &str) -> Result<()> {
        let start = self.start(buffer.len() as u64, position, what)?;
        let mut filled = 0;
        while filled < buffer.len() {
            let read = self.source.read(&mut buffer[filled..], start + filled as u64)?;
            if read == 0 {
                return Err(OrreryError::plain(format!(
                    "{what}: the read stopped short of the file's size"
                )));
            }
            filled += read;
        }
        Ok(())
    }

    fn start(&self, length: u64, position: i128, what: &str) -> Result<u64> {
        u64::try_from(position)
            .ok()
            .filter(|start| start.checked_add(length).is_some_and(|end| end <= self.size))
            .ok_or_else(|| damaged(format!("{what} is truncated")))
    }

    fn read(&self, position: i128, length: u64) -> Result<Vec<u8>> {
        // More than a `Buffer` can have. Node fails before it looks at the file's size.
        const MAX_BUFFER: u64 = (1 << 53) - 1;
        if length > MAX_BUFFER {
            return Err(OrreryError::plain(format!(
                "The value of \"size\" is out of range. It must be >= 0 && <= {MAX_BUFFER}. Received {length}"
            )));
        }
        // Before the memory is taken: the length is what the archive says.
        self.start(length, position, "archive")?;
        let mut buffer = vec![0; usize::try_from(length).map_err(|_| out_of_range())?];
        self.fill(&mut buffer, position, "archive")?;
        Ok(buffer)
    }
}

fn bytes_at<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N]> {
    at.checked_add(N)
        .and_then(|end| bytes.get(at..end))
        .and_then(|field| field.try_into().ok())
        .ok_or_else(out_of_range)
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16> {
    bytes_at(bytes, at).map(u16::from_le_bytes)
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32> {
    bytes_at(bytes, at).map(u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], at: usize) -> Result<u64> {
    bytes_at(bytes, at).map(u64::from_le_bytes)
}

/// `bytes.subarray(start, end)`: whatever part of the range is there.
fn part(bytes: &[u8], start: usize, end: usize) -> &[u8] {
    let end = end.min(bytes.len());
    bytes.get(start..end).unwrap_or_default()
}

pub(crate) fn read_archive_in(
    source: &impl ArchiveSource,
    keep: &[&str],
    only: Option<&[&str]>,
) -> Result<ArchiveListing> {
    let size = source.size()?;
    let reader = Reader { source, size };
    if size < 22 {
        return Err(damaged("not an archive"));
    }
    let end = reader.read(i128::from(size) - 22, 22)?;
    if u32_at(&end, 0)? != END_RECORD {
        return Err(damaged("archive has no end record"));
    }
    let mut count = u64::from(u16_at(&end, 10)?);
    let mut central_size = u64::from(u32_at(&end, 12)?);
    let mut central_start = u64::from(u32_at(&end, 16)?);
    if count == MAX16 || central_size == MAX32 || central_start == MAX32 {
        let locator = reader.read(i128::from(size) - 42, 20)?;
        if u32_at(&locator, 0)? != ZIP64_LOCATOR {
            return Err(damaged("archive has no ZIP64 locator"));
        }
        let record = reader.read(u64_at(&locator, 8)?.into(), 56)?;
        if u32_at(&record, 0)? != ZIP64_END_RECORD {
            return Err(damaged("archive has no ZIP64 end record"));
        }
        count = u64_at(&record, 32)?;
        central_size = u64_at(&record, 40)?;
        central_start = u64_at(&record, 48)?;
    }
    let central = reader.read(central_start.into(), central_size)?;
    let mut listing = ArchiveListing::default();
    let mut at = 0;
    for _ in 0..count {
        if u32_at(&central, at)? != CENTRAL_HEADER {
            return Err(damaged("archive central directory is damaged"));
        }
        let crc = u32_at(&central, at + 16)?;
        let mut size = u64::from(u32_at(&central, at + 24)?);
        let name_end = at + 46 + usize::from(u16_at(&central, at + 28)?);
        let extra_end = name_end + usize::from(u16_at(&central, at + 30)?);
        let next = extra_end + usize::from(u16_at(&central, at + 32)?);
        let mut offset = u64::from(u32_at(&central, at + 42)?);
        let name = buffer::to_utf8(part(&central, at + 46, name_end));
        let extra = part(&central, name_end, extra_end);
        if extra.len() >= 4 && u16_at(extra, 0)? == 0x0001 {
            let mut field = 4;
            if size == MAX32 {
                size = u64_at(extra, field)?;
                field += 16; // uncompressed, then compressed
            }
            if offset == MAX32 {
                offset = u64_at(extra, field)?;
            }
        }
        at = next;
        if only.is_some_and(|only| !only.contains(&&*name)) {
            continue;
        }
        let mut kept = (keep.contains(&&*name) && size <= KEPT_LIMIT).then(Vec::new);
        let local = reader.read(offset.into(), 30)?;
        if u32_at(&local, 0)? != LOCAL_HEADER {
            return Err(damaged(format!("archive entry {name} is damaged")));
        }
        if u16_at(&local, 8)? != 0 {
            return Err(damaged(format!("archive entry {name} is compressed")));
        }
        let mut position = i128::from(offset) + 30 + i128::from(u16_at(&local, 26)?) + i128::from(u16_at(&local, 28)?);
        let (mut hash, mut check) = (Sha256::new(), Hasher::new());
        let mut buffer = vec![0; CHUNK];
        let what = format!("archive entry {name}");
        let mut left = size;
        while left > 0 {
            let length = usize::try_from(left).map_or(CHUNK, |left| left.min(CHUNK));
            let chunk = &mut buffer[..length];
            reader.fill(chunk, position, &what)?;
            hash.update(&chunk);
            check.update(chunk);
            if let Some(kept) = &mut kept {
                kept.extend_from_slice(chunk);
            }
            position += length as i128;
            left -= length as u64;
        }
        if check.finalize() != crc {
            return Err(damaged(format!("archive entry {name} fails its checksum")));
        }
        if listing.entries.contains_key(&name) {
            return Err(damaged(format!("archive entry {name} is listed twice")));
        }
        if let Some(kept) = kept {
            listing.texts.insert(name.clone(), kept);
        }
        let digest = if name.ends_with('/') {
            String::new()
        } else {
            buffer::to_hex(&hash.finalize())
        };
        listing.entries.insert(name, digest);
    }
    Ok(listing)
}

/// Read an archive this module wrote and hash every entry's bytes, checking each CRC; fails if it is
/// malformed. With `only`, just those entries are read and listed, so a small record can be found
/// without reading a whole store's backup.
pub async fn read_archive(
    path: &str,
    keep: &'static [&'static str],
    only: Option<&'static [&'static str]>,
) -> Result<ArchiveListing> {
    let path = path.to_owned();
    fs::blocking(move || {
        let file = sync::open(path, OpenFlags::R)?;
        let listing = read_archive_in(&file, keep, only);
        file.close()?;
        listing
    })
    .await
}

#[cfg(test)]
mod tests {
    use orrery_testkit::local;

    use super::*;

    /// A file whose reads come back in pieces of at most `piece` bytes.
    struct Short<'a> {
        file: &'a File,
        piece: usize,
    }

    impl ArchiveSource for Short<'_> {
        fn size(&self) -> SysResult<u64> {
            ArchiveSource::size(self.file)
        }

        fn read(&self, buffer: &mut [u8], position: u64) -> SysResult<usize> {
            let length = buffer.len().min(self.piece);
            ArchiveSource::read(self.file, &mut buffer[..length], position)
        }
    }

    /// #947 review: a successful read may return fewer bytes than asked without reaching the end.
    #[test]
    fn reads_an_archive_whose_reads_come_back_in_short_pieces_and_a_read_that_stops_early_is_not_damage() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().to_str().unwrap();
        let at = |path: &str| node_path::join(&[root, path]);
        let slot = at("slot.zip");
        sync::write_file(&slot, "").unwrap();
        sync::mkdir_all(at("runs")).unwrap();
        // Longer than the reader takes at once, so both of its loops have to keep their place.
        sync::write_file(at("runs/a.jsonl"), "one line\n".repeat(CHUNK / 8)).unwrap();
        sync::write_file(at("manifest.json"), "{}").unwrap();
        let entry = |path: &str, kind| ArchiveEntry {
            path: path.to_owned(),
            kind,
            mtime: None,
        };
        let entries = vec![
            entry("runs", EntryKind::Dir),
            entry("runs/a.jsonl", EntryKind::File),
            entry("manifest.json", EntryKind::File),
        ];
        local(write_archive_slot(&slot, root, entries)).unwrap();
        let file = sync::open(&slot, OpenFlags::R).unwrap();
        let read = |piece| read_archive_in(&Short { file: &file, piece }, &[], None);
        let whole = read(usize::MAX).unwrap().entries;
        assert_eq!(whole.len(), 3);
        // At most 7 bytes per read: the same listing.
        assert_eq!(read(7).unwrap().entries, whole);
        // Reads that return nothing inside the file's size prove nothing: a plain error, not damage.
        let error = read(0).unwrap_err();
        assert!(error.message().contains("stopped short"), "{error}");
        assert!(error.attached::<ArchiveDamaged>().is_none());
    }
}
