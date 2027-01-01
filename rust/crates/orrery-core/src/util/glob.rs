//! Expand config-style glob patterns into a sorted list of absolute file paths, as Node 24's
//! `fs.promises.glob` finds them.

use std::collections::{HashMap, HashSet};
use std::fs::FileType;

use indexmap::IndexMap;
use orrery_base::OrreryError;
use orrery_base::node_path::{is_absolute, join, resolve};
use orrery_js::regexp;

use super::minimatch::{Segment, check_length, expand_braces};

fn has_glob(text: &str) -> bool {
    text.contains(['*', '?', '[', '{'])
}

/// Split an absolute glob into the longest literal directory prefix and the pattern below it.
fn split_glob(pattern: &str) -> (String, String) {
    let parts: Vec<String> = regexp!(r"[\\/]+").split(pattern).into_iter().flatten().collect();
    let literal = parts.iter().take_while(|part| !has_glob(part)).count();
    let cwd = parts[..literal].join("/");
    (
        if cwd.is_empty() { "/".to_owned() } else { cwd },
        parts[literal..].join("/"),
    )
}

/// Resolve `patterns` (relative ones against `base_dir`) to absolute paths, deduped and sorted.
pub fn expand_patterns(patterns: &[String], base_dir: &str) -> Result<Vec<String>, OrreryError> {
    let mut files = HashSet::new();
    for pattern in patterns {
        let (cwd, rest) = if is_absolute(pattern) {
            split_glob(pattern)
        } else {
            (base_dir.to_owned(), pattern.clone())
        };
        if has_glob(&rest) {
            files.extend(
                Walk::new(&rest, &cwd)?
                    .run()
                    .into_iter()
                    .map(|found| join(&[&cwd, &found])),
            );
        } else {
            files.insert(join(&[&cwd, &rest]));
        }
    }
    let mut files: Vec<String> = files.into_iter().collect();
    files.sort_by(|a, b| orrery_js::string::compare(a, b));
    Ok(files)
}

const PLATFORM_IGNORES_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// The segments of a pattern, made cheaper to walk: braces expanded, `.` and `a/..` taken out, and
/// patterns another one covers dropped.
fn pattern_parts(pattern: &str, windows: bool) -> Result<Vec<Vec<String>>, OrreryError> {
    check_length(pattern)?;
    // `windowsPathsNoEscape`: a backslash is a separator on every platform.
    let parts = expand_braces(&pattern.replace('\\', "/"))?
        .iter()
        .map(|text| slash_split(text, windows))
        .collect();
    Ok(merge_covered(simplify(parts)))
}

/// `text.split(/\/+/)`, which keeps both slashes that begin a Windows share.
fn slash_split(text: &str, windows: bool) -> Vec<String> {
    let mut parts: Vec<String> = regexp!(r"\/+").split(text).into_iter().flatten().collect();
    if windows && regexp!(r"^\/\/[^/]+").test(text) {
        parts.insert(0, String::new());
    }
    parts
}

fn simplify(mut patterns: Vec<Vec<String>>) -> Vec<Vec<String>> {
    loop {
        let mut changed = false;
        let mut n = 0;
        while n < patterns.len() {
            let mut parts = std::mem::take(&mut patterns[n]);
            let mut others = Vec::new();
            split_parent_after_globstar(&mut parts, &mut others);
            changed |= !others.is_empty();
            patterns.extend(others);
            changed |= drop_empty_parts(&mut parts);
            changed |= drop_parents(&mut parts);
            patterns[n] = parts;
            n += 1;
        }
        if !changed {
            return patterns;
        }
    }
}

/// `a/**/../b/c` is `a/../b/c` and `a/**/b/c`; `**/**` is `**`.
fn split_parent_after_globstar(parts: &mut Vec<String>, others: &mut Vec<Vec<String>>) {
    let mut from = 0;
    while let Some(at) = parts
        .iter()
        .skip(from)
        .position(|part| part == "**")
        .map(|at| at + from)
    {
        while parts.get(at + 1).is_some_and(|part| part == "**") {
            parts.remove(at + 1);
        }
        let plain = |i: usize| {
            parts
                .get(i)
                .is_some_and(|part| !matches!(part.as_str(), "" | "." | ".."))
        };
        if parts.get(at + 1).is_some_and(|part| part == "..") && plain(at + 2) && plain(at + 3) {
            parts.remove(at);
            let mut other = parts.clone();
            other[at] = "**".to_owned();
            others.push(other);
            from = at;
        } else {
            from = at + 1;
        }
    }
}

fn drop_empty_parts(parts: &mut Vec<String>) -> bool {
    let mut changed = false;
    let mut i = 1;
    while i + 1 < parts.len() {
        let root = i == 1 && parts[0].is_empty() && parts[1].is_empty();
        if !root && matches!(parts[i].as_str(), "" | ".") {
            parts.remove(i);
            changed = true;
        } else {
            i += 1;
        }
    }
    if let [first, second] = &parts[..]
        && first == "."
        && matches!(second.as_str(), "" | ".")
    {
        parts.pop();
        changed = true;
    }
    changed
}

/// `a/../b` is `b`.
fn drop_parents(parts: &mut Vec<String>) -> bool {
    let mut changed = false;
    let mut from = 1;
    while let Some(at) = parts
        .iter()
        .skip(from)
        .position(|part| part == "..")
        .map(|at| at + from)
    {
        if at > 0 && !matches!(parts[at - 1].as_str(), "" | "." | ".." | "**") {
            changed = true;
            let need_dot = at == 1 && parts.get(at + 1).is_some_and(|part| part == "**");
            parts.splice(at - 1..=at, need_dot.then(|| ".".to_owned()));
            if parts.is_empty() {
                parts.push(String::new());
            }
            // The search goes on from the part after the one before the pair.
            from = at - 1;
        } else {
            from = at + 1;
        }
    }
    changed
}

fn merge_covered(mut patterns: Vec<Vec<String>>) -> Vec<Vec<String>> {
    for i in 0..patterns.len().saturating_sub(1) {
        for j in i + 1..patterns.len() {
            if let Some(merged) = parts_match(&patterns[i], &patterns[j]) {
                patterns[i] = Vec::new();
                patterns[j] = merged;
                break;
            }
        }
    }
    patterns.retain(|parts| !parts.is_empty());
    patterns
}

/// One pattern for both, when one of them already covers the other.
fn parts_match(a: &[String], b: &[String]) -> Option<Vec<String>> {
    let (mut ai, mut bi) = (0, 0);
    let mut out = Vec::new();
    // Which of the two has the `*`.
    let mut wider = None;
    let named = |part: &String| !part.is_empty() && !part.starts_with('.') && part != "**";
    while let (Some(x), Some(y)) = (a.get(ai), b.get(bi)) {
        if x == y {
            out.push(x.clone());
            ai += 1;
            bi += 1;
        } else if x == "**" && a.get(ai + 1) == Some(y) {
            out.push(x.clone());
            ai += 1;
        } else if y == "**" && b.get(bi + 1) == Some(x) {
            out.push(y.clone());
            bi += 1;
        } else {
            let (side, part) = if x == "*" && named(y) {
                ('a', x)
            } else if y == "*" && named(x) {
                ('b', y)
            } else {
                return None;
            };
            if wider.is_some_and(|wider| wider != side) {
                return None;
            }
            wider = Some(side);
            out.push(part.clone());
            ai += 1;
            bi += 1;
        }
    }
    (a.len() == b.len()).then_some(out)
}

/// A small set that keeps the order things were added in, as a JavaScript `Set` does.
#[derive(Clone, Default)]
struct Indexes(Vec<usize>);

impl Indexes {
    fn of(index: usize) -> Self {
        Indexes(vec![index])
    }
    fn add(&mut self, index: usize) {
        if !self.has(index) {
            self.0.push(index);
        }
    }
    fn has(&self, index: usize) -> bool {
        self.0.contains(&index)
    }
}

/// Where the walk stands in one pattern: the segments that the entries of a directory may match.
#[derive(Clone)]
struct Position {
    pattern: usize,
    indexes: Indexes,
    /// The `**` segments that already went through a symbolic link, and go no deeper.
    symlinks: Indexes,
}

impl Position {
    fn child(&self, indexes: Indexes, symlinks: Indexes) -> Position {
        Position {
            pattern: self.pattern,
            indexes,
            symlinks,
        }
    }
    fn at(&self, index: usize) -> Position {
        self.child(Indexes::of(index), Indexes::default())
    }
}

struct Pattern {
    segments: Vec<Segment>,
    /// `parts[i..].join("/")` for each `i`: two patterns with the same rest are one from there on.
    rests: Vec<String>,
}

impl Pattern {
    fn last(&self) -> usize {
        self.segments.len() - 1
    }
    fn test(&self, index: usize, name: &str) -> bool {
        self.segments.get(index).is_some_and(|segment| segment.test(name))
    }
    fn is_globstar(&self, index: usize) -> bool {
        matches!(self.segments.get(index), Some(Segment::GlobStar))
    }
    fn name(&self, index: usize) -> Option<&str> {
        match self.segments.get(index) {
            Some(Segment::Name(name)) => Some(name),
            _ => None,
        }
    }
    fn rest(&self, index: usize) -> String {
        self.rests.get(index).cloned().unwrap_or_default()
    }
}

struct Entry {
    name: String,
    kind: FileType,
}

/// Node's `Glob`, one directory at a time.
struct Walk {
    root: String,
    patterns: Vec<Pattern>,
    seen: HashMap<String, HashSet<String>>,
    kinds: HashMap<String, Option<FileType>>,
    results: Vec<String>,
    found: HashSet<String>,
    next: IndexMap<String, Vec<Position>>,
}

impl Walk {
    fn new(pattern: &str, root: &str) -> Result<Walk, OrreryError> {
        let mut patterns = Vec::new();
        for parts in pattern_parts(pattern, cfg!(windows))? {
            let segments = parts
                .iter()
                .map(|part| Segment::parse(part, PLATFORM_IGNORES_CASE))
                .collect::<Result<Vec<_>, _>>()?;
            let rests = (0..parts.len()).map(|i| parts[i..].join("/")).collect();
            patterns.push(Pattern { segments, rests });
        }
        Ok(Walk {
            root: root.to_owned(),
            patterns,
            seen: HashMap::new(),
            kinds: HashMap::new(),
            results: Vec::new(),
            found: HashSet::new(),
            next: IndexMap::new(),
        })
    }

    fn run(mut self) -> Vec<String> {
        let start = |pattern| Position {
            pattern,
            indexes: Indexes::of(0),
            symlinks: Indexes::default(),
        };
        let mut queue = vec![(".".to_owned(), (0..self.patterns.len()).map(start).collect::<Vec<_>>())];
        let patterns = std::mem::take(&mut self.patterns);
        while let Some((path, positions)) = queue.pop() {
            for position in positions {
                if let Some(pattern) = patterns.get(position.pattern) {
                    self.visit(&path, pattern, &position);
                }
            }
            queue.extend(self.next.drain(..));
        }
        self.results
    }

    /// `lstat`, remembered.
    fn kind(&mut self, path: &str) -> Option<FileType> {
        if let Some(known @ Some(_)) = self.kinds.get(path) {
            return *known;
        }
        let kind = std::fs::symlink_metadata(path).ok().map(|meta| meta.file_type());
        self.kinds.insert(path.to_owned(), kind);
        kind
    }

    /// Notes that `position` reached `path`. False when any of it was there before.
    fn enter(&mut self, path: &str, pattern: &Pattern, position: &Position) -> bool {
        let seen = self.seen.entry(path.to_owned()).or_default();
        let before = seen.len();
        seen.extend(position.indexes.0.iter().map(|index| pattern.rest(*index)));
        seen.len() == before + position.indexes.0.len()
    }

    fn was_seen(&self, path: &str, pattern: &Pattern, index: usize) -> bool {
        self.seen
            .get(path)
            .is_some_and(|seen| seen.contains(&pattern.rest(index)))
    }

    fn add_result(&mut self, path: &str) {
        if self.found.insert(path.to_owned()) {
            self.results.push(path.to_owned());
        }
    }

    fn enqueue(&mut self, path: &str, position: Position) {
        self.next.entry(path.to_owned()).or_default().push(position);
    }

    fn visit(&mut self, path: &str, pattern: &Pattern, position: &Position) {
        if !self.enter(path, pattern, position) {
            return;
        }
        let full = resolve(&[&self.root, path]);
        let kind = self.kind(&full);
        let last = pattern.last();
        let past_symlinks = position.indexes.0.iter().any(|index| !position.symlinks.has(*index));
        let is_directory = kind.is_some_and(|kind| kind.is_dir() || (kind.is_symlink() && past_symlinks));
        let is_last = position.indexes.has(last)
            || (is_directory
                && pattern.name(last) == Some("")
                && last > 0
                && position.indexes.has(last - 1)
                && pattern.is_globstar(last - 1));

        if position.indexes.has(0)
            && let Some(first) = pattern.name(0)
        {
            let start = match first {
                _ if cfg!(windows) && first.ends_with(':') => Some(format!("{first}\\")),
                "" => Some("/".to_owned()),
                ".." => Some("../".to_owned()),
                "." => Some(".".to_owned()),
                _ => None,
            };
            if let Some(start) = start {
                self.enqueue(&start, position.at(1));
                return;
            }
        }

        if is_last && let Some(name) = pattern.name(last) {
            // Add the result if it exists.
            if self.kind(&join(&[&full, name])).is_some() && (!name.is_empty() || is_directory) {
                self.add_result(&join(&[path, name]));
            }
            if position.indexes.0 == [last] {
                return;
            }
        } else if is_last
            && pattern.is_globstar(last)
            && (path != "." || pattern.name(0) == Some(".") || (last == 0 && kind.is_some()))
        {
            // The pattern ends with `**`. The start itself only counts when the pattern is `**`
            // alone or begins with `.`.
            self.add_result(path);
        }
        if !is_directory {
            return;
        }

        let only = match position.indexes.0[..] {
            [index] => pattern.name(index),
            _ => None,
        };
        let children = match only {
            Some(name) => match self.kind(&join(&[&full, name])) {
                Some(kind) => vec![Entry {
                    name: name.to_owned(),
                    kind,
                }],
                None => return,
            },
            None => read_dir(&full),
        };
        for entry in children {
            self.visit_child(path, &full, pattern, position, &entry, is_last);
        }
    }

    fn visit_child(
        &mut self,
        path: &str,
        full: &str,
        pattern: &Pattern,
        position: &Position,
        entry: &Entry,
        is_last: bool,
    ) {
        let last = pattern.last();
        let name = entry.name.as_str();
        let entry_path = join(&[path, name]);
        self.kinds.insert(join(&[full, name]), Some(entry.kind));
        let is_dir = entry.kind.is_dir();
        let is_symlink = entry.kind.is_symlink();

        let mut children = Indexes::default();
        let mut symlinks = Indexes::default();
        for &index in &position.indexes.0 {
            let next = index + 1;
            match pattern.segments.get(index) {
                Some(Segment::GlobStar) => {
                    let through_link = position.symlinks.has(index);
                    let next_matches = pattern.test(next, name);
                    let after = (next..=last + 1).find(|i| !pattern.is_globstar(*i)).unwrap_or(next);
                    if name.starts_with('.') && !pattern.test(after, name) {
                        continue;
                    }
                    if !through_link && is_dir {
                        children.add(index);
                    } else if !through_link && index == last {
                        self.add_result(&entry_path);
                    }
                    // What comes after `**` may match right here.
                    if next_matches && next == last && !is_last {
                        self.add_result(&entry_path);
                    } else if next_matches && is_dir {
                        children.add(index + 2);
                    }
                    // Not behind a link, as Node since 24.22: before, `**/../**` went into one.
                    if (next_matches || pattern.name(0) == Some(".")) && is_dir && !through_link {
                        children.add(next);
                    }
                    if is_symlink {
                        symlinks.add(index);
                    }
                    if pattern.name(next) == Some("..") && is_dir {
                        self.visit_parent(path, pattern, position, next);
                    }
                }
                Some(Segment::Name(own)) => {
                    if own == name && index != last {
                        children.add(next);
                    } else if own == "." && pattern.test(next, name) {
                        if next == last {
                            self.add_result(&entry_path);
                        } else {
                            children.add(next + 1);
                        }
                    }
                }
                Some(Segment::Magic(own)) if own.test(name) => {
                    if index == last {
                        self.add_result(&entry_path);
                    } else if is_dir {
                        children.add(next);
                    }
                }
                Some(Segment::Magic(_)) | None => {}
            }
        }
        if !children.0.is_empty() {
            self.enqueue(&entry_path, position.child(children, symlinks));
        }
    }

    /// `**/..`: both this directory and the one above it take the rest of the pattern.
    fn visit_parent(&mut self, path: &str, pattern: &Pattern, position: &Position, index: usize) {
        let parent = join(&[path, ".."]);
        if index < pattern.last() {
            for at in [path, parent.as_str()] {
                if !self.next.contains_key(at) && !self.was_seen(at, pattern, index + 1) {
                    self.enqueue(at, position.at(index + 1));
                }
            }
            return;
        }
        if !self.was_seen(path, pattern, index) {
            self.enter(path, pattern, &position.at(index));
            self.add_result(path);
        }
        if !self.was_seen(&parent, pattern, index) {
            self.enter(&parent, pattern, &position.at(index));
            self.add_result(&parent);
        }
    }
}

/// The entries of a directory; none for one that cannot be read.
fn read_dir(path: &str) -> Vec<Entry> {
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            Some(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                kind: entry.file_type().ok()?,
            })
        })
        .collect()
}

/// `path.matchesGlob(path, pattern)` for this platform.
pub fn matches_glob(path: &str, pattern: &str) -> Result<bool, OrreryError> {
    matches_glob_on(path, pattern, cfg!(windows))
}

/// `path.posix.matchesGlob(path, pattern)`.
pub fn posix_matches_glob(path: &str, pattern: &str) -> Result<bool, OrreryError> {
    matches_glob_on(path, pattern, false)
}

fn is_drive(part: &str) -> bool {
    regexp!(r"^[a-z]:$", "i").test(part)
}

fn matches_glob_on(path: &str, pattern: &str, windows: bool) -> Result<bool, OrreryError> {
    if pattern.is_empty() {
        return Ok(path.is_empty());
    }
    let path = if windows {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    };
    // Every alternative is read before the first is tried: one that is no pattern refuses them all.
    let mut alternatives = Vec::new();
    for parts in pattern_parts(pattern, windows)? {
        let mut segments = Vec::with_capacity(parts.len());
        for (index, part) in parts.iter().enumerate() {
            // The drive of a Windows path is never a pattern.
            segments.push(if windows && index == 0 && regexp!(r"^[a-z]:", "i").test(part) {
                Segment::Name(part.clone())
            } else {
                Segment::parse(part, PLATFORM_IGNORES_CASE)?
            });
        }
        alternatives.push(segments);
    }
    for mut segments in alternatives {
        let mut file = slash_split(&path, windows);
        while drop_empty_parts(&mut file) | drop_file_parents(&mut file, windows) {}
        if let (Some(own), Some(Segment::Name(drive))) = (file.first(), segments.first_mut())
            && windows
            && is_drive(own)
            && drive.eq_ignore_ascii_case(own)
        {
            drive.clone_from(own);
        }
        if matches_parts(&file, &segments) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `a/../b` is `b` in a path too, but never above a drive.
fn drop_file_parents(parts: &mut Vec<String>, windows: bool) -> bool {
    let mut changed = false;
    let mut from = 1;
    while let Some(at) = parts
        .iter()
        .skip(from)
        .position(|part| part == "..")
        .map(|at| at + from)
    {
        let before = parts[at - 1].as_str();
        if matches!(before, "" | "." | ".." | "**") || (windows && is_drive(before)) {
            from = at + 1;
        } else {
            parts.drain(at - 1..=at);
            changed = true;
            from = (at - 1).max(1);
        }
    }
    if parts.is_empty() {
        parts.push(String::new());
    }
    changed
}

/// Whether `segments` without a `**` take the start of `file`, and what is left of it is nothing or
/// a last slash.
fn matches_plain(file: &[String], segments: &[Segment]) -> bool {
    if file.len() < segments.len() || !segments.iter().zip(file).all(|(segment, part)| segment.test(part)) {
        return false;
    }
    match &file[segments.len()..] {
        [] => true,
        [last] => last.is_empty(),
        _ => false,
    }
}

/// What `**` never goes into.
fn hidden(part: &str) -> bool {
    part.starts_with('.')
}

fn matches_parts(file: &[String], segments: &[Segment]) -> bool {
    let is_globstar = |segment: &Segment| matches!(segment, Segment::GlobStar);
    let Some(first) = segments.iter().position(is_globstar) else {
        return matches_plain(file, segments);
    };
    let last = segments.iter().rposition(is_globstar).unwrap_or(first);
    let (head, tail) = (&segments[..first], &segments[last + 1..]);
    if !head.is_empty() && !matches_plain(&file[..file.len().min(head.len())], head) {
        return false;
    }
    let file = &file[head.len().min(file.len())..];
    if tail.len() > file.len() {
        return false;
    }
    let mut taken = tail.len();
    if !tail.is_empty() && !matches_plain(&file[file.len() - taken..], tail) {
        // A path may end in a slash the pattern does not have.
        if file.last().is_some_and(|part| !part.is_empty()) || tail.len() == file.len() {
            return false;
        }
        taken += 1;
        if !matches_plain(&file[file.len() - taken..], tail) {
            return false;
        }
    }
    let length = file.len() - taken;
    if first == last {
        return (taken > 0 || length > 0) && !file[..length].iter().any(|part| hidden(part));
    }
    let bodies: Vec<&[Segment]> = segments[first + 1..last].split(is_globstar).collect();
    let rooms: Vec<usize> = bodies
        .iter()
        .scan(0, |before, body| {
            let room = *before;
            *before += body.len();
            Some(room)
        })
        .collect();
    // Node leaves room after a body for the parts of as many bodies from the front as follow it, not for
    // those that follow it. With bodies of different lengths it looks in too few places, or in too many.
    let bodies: Vec<Body> = bodies
        .into_iter()
        .zip(rooms.into_iter().rev())
        .map(|(segments, room)| Body {
            segments,
            last: length.checked_sub(room + segments.len()),
        })
        .collect();
    matches_bodies(file, 0, &bodies, taken > 0, 0).unwrap_or(false)
}

/// The segments between two `**`, and the last part of a path where they may begin.
struct Body<'a> {
    segments: &'a [Segment],
    last: Option<usize>,
}

const MAX_GLOBSTAR_DEPTH: usize = 200;

/// Whether `bodies` match in turn from the part `from`. `None`: no match, and none further on either.
fn matches_bodies(file: &[String], from: usize, bodies: &[Body], saw_tail: bool, depth: usize) -> Option<bool> {
    let Some((Body { segments, last }, rest)) = bodies.split_first() else {
        // What the segments after the last `**` took is looked at here too.
        let left = &file[from..];
        return Some(!left.iter().any(|part| hidden(part)) && (saw_tail || !left.is_empty()));
    };
    for at in from..=(*last)? {
        let next = at + segments.len();
        let window = file.get(at..next);
        if window.is_some_and(|window| matches_plain(window, segments))
            && depth < MAX_GLOBSTAR_DEPTH
            && let found @ (Some(true) | None) = matches_bodies(file, next, rest, saw_tail, depth + 1)
        {
            return found;
        }
        if file.get(at).is_some_and(|part| hidden(part)) {
            return Some(false);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::matches_glob_on;
    use orrery_vectors::Answer;

    /// `path.win32.matchesGlob`, which any platform can answer.
    #[test]
    fn matches_windows_paths_as_node_does() {
        #[derive(serde::Deserialize)]
        struct Match {
            path: String,
            pattern: String,
        }
        orrery_vectors::load("core/glob.match-windows").check(|case| {
            let Match { path, pattern } = case.input();
            Answer::json(&matches_glob_on(&path, &pattern, true).unwrap())
        });
    }
}
