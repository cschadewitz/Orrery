//! How wide a permission rule's paths and title pattern are: whether each narrows the rule to
//! something, or reaches (nearly) everything while looking like it does. Used only for an `allow`
//! in the sidecar (`is_wildcard_permission_rule`). Lexical, because the app says by the same test
//! which saved rules are ignored.

use orrery_js::regexp::RegExp;
use orrery_js::string;

/// Fewer literal characters than this, in a pattern that is not one exact title, name nothing.
const TITLE_LITERALS_MIN: usize = 3;

/// `C:` taken off the front of a path.
fn without_drive(path: &str) -> &str {
    match path.as_bytes() {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => &path[2..],
        _ => path,
    }
}

/// Whether a normalised path is the top of a file system, or only ways up out of the workspace:
/// `/`, `C:/`, a network server without a share, `../..`, and the workspace root (`""`).
pub(crate) fn is_root_path(path: &str) -> bool {
    without_drive(path).bytes().all(|byte| byte == b'/')
        || path.strip_prefix("//").is_some_and(|server| !server.contains('/'))
        || path.split('/').all(|segment| segment == "..")
}

/// Whether a normalised prefix covers a file system or somebody's whole home directory. A prefix
/// is compared character by character, so `/h` covers everything `/home` does, and `C` a whole
/// Windows drive.
pub(crate) fn is_wide_path_prefix(prefix: &str) -> bool {
    let is_letter = matches!(prefix.as_bytes(), [letter] if letter.is_ascii_alphabetic());
    if is_root_path(prefix) || is_letter {
        return true;
    }
    let path = without_drive(prefix).to_lowercase();
    let in_homes = |homes: &str| path.strip_prefix(homes).is_some_and(|name| !name.contains('/'));
    path.starts_with('/')
        && (["/home/", "/users/", "/root"].iter().any(|top| top.starts_with(&path))
            || in_homes("/home/")
            || in_homes("/users/"))
}

/// Whether a title pattern names something: every title it matches holds at least a few literal
/// characters the pattern spells out, or it is one of a few exact titles (`^ok$`, which is what
/// Orrery writes for a short title). `.`, `[^]`, `\w+`, `^(?!x)` and `a|.` name nothing. Asked of the
/// pattern itself and not by trying it on sample titles, since a pattern can be written around
/// any sample. An invalid pattern names something: it never matches for an allow.
pub(crate) fn title_pattern_names_something(pattern: &str) -> bool {
    let names = |part: &Part| part.literals >= TITLE_LITERALS_MIN || (part.exact && part.from && part.to);
    RegExp::new(pattern, "").is_err() || read_alternatives(pattern).iter().all(names)
}

/// One alternative of a pattern: what every text it matches must hold.
struct Part {
    /// Literal characters any match holds, at the least; counted up to `TITLE_LITERALS_MIN`.
    literals: usize,
    /// Nothing in it stands for a character the pattern does not spell out.
    exact: bool,
    /// It starts with `^`, and ends with `$`.
    from: bool,
    to: bool,
}

/// One unit without its quantifier: a character, a class or a group.
struct Atom {
    literals: usize,
    exact: bool,
}

/// How often a unit stands there: at the least, and whether there is a most.
struct Times {
    least: usize,
    bounded: bool,
}

/// The alternatives of a group, or of the whole pattern, as far as they are read.
struct Group {
    parts: Vec<Part>,
    /// Nothing of the last alternative was read yet, so that a `^` is its start.
    first: bool,
    /// A lookaround holds no characters of its own; it can only narrow.
    looks_around: bool,
}

impl Group {
    fn new(looks_around: bool) -> Self {
        let mut group = Self {
            parts: vec![],
            first: true,
            looks_around,
        };
        group.next_alternative();
        group
    }

    fn next_alternative(&mut self) {
        self.first = true;
        self.parts.push(Part {
            literals: 0,
            exact: true,
            from: false,
            to: false,
        });
    }

    fn start(&mut self) {
        let first = std::mem::replace(&mut self.first, false);
        if let Some(part) = self.parts.last_mut() {
            part.from |= first;
        }
    }

    fn end(&mut self) {
        self.first = false;
        if let Some(part) = self.parts.last_mut() {
            part.to = true;
        }
    }

    fn add(&mut self, atom: &Atom, times: &Times) {
        self.first = false;
        if let Some(part) = self.parts.last_mut() {
            part.to = false;
            let literals = atom.literals * times.least.min(TITLE_LITERALS_MIN);
            part.literals = TITLE_LITERALS_MIN.min(part.literals + literals);
            part.exact &= atom.exact && times.bounded;
        }
    }

    fn atom(&self) -> Atom {
        if self.looks_around {
            return Atom::exact(0);
        }
        Atom {
            literals: self.parts.iter().map(|part| part.literals).min().unwrap_or_default(),
            exact: self.parts.iter().all(|part| part.exact),
        }
    }
}

impl Atom {
    const fn exact(literals: usize) -> Self {
        Self { literals, exact: true }
    }

    const CHOICE: Self = Self {
        literals: 0,
        exact: false,
    };
}

/// The top-level alternatives of a valid pattern, read conservatively: what is not known counts for
/// nothing.
fn read_alternatives(pattern: &str) -> Vec<Part> {
    // JavaScript reads a pattern by UTF-16 units, so a character outside the BMP is two of them.
    let units = string::units(pattern);
    let mut rest = Units(&units);
    let mut outer: Vec<Group> = vec![];
    let mut group = Group::new(false);
    loop {
        let atom = if rest.skip(b'|') {
            group.next_alternative();
            continue;
        } else if rest.skip(b'^') {
            group.start();
            continue;
        } else if rest.skip(b'$') {
            group.end();
            continue;
        } else if let Some(looks_around) = rest.group() {
            outer.push(std::mem::replace(&mut group, Group::new(looks_around)));
            continue;
        } else if rest.0.is_empty() || rest.is(0, b')') {
            let Some(around) = outer.pop() else {
                return group.parts;
            };
            rest.skip(b')');
            std::mem::replace(&mut group, around).atom()
        } else {
            rest.atom()
        };
        group.add(&atom, &rest.times());
    }
}

/// What of a pattern is still to be read. Each unit is read where the last one ended, and each
/// character of it once: a rule comes from a file, and a long one must not hold up whoever loads it.
struct Units<'a>(&'a [u16]);

fn is_ascii(unit: u16, kind: fn(&u8) -> bool) -> bool {
    u8::try_from(unit).is_ok_and(|byte| kind(&byte))
}

impl Units<'_> {
    fn is(&self, at: usize, byte: u8) -> bool {
        self.0.get(at) == Some(&u16::from(byte))
    }

    fn take(&mut self, count: usize) {
        self.0 = self.0.get(count..).unwrap_or_default();
    }

    fn skip(&mut self, byte: u8) -> bool {
        let found = self.is(0, byte);
        if found {
            self.take(1);
        }
        found
    }

    /// The start of a group, `(`, `(?:`, `(?i:`, `(?<name>`, and whether it is a lookaround.
    fn group(&mut self) -> Option<bool> {
        if !self.skip(b'(') {
            return None;
        }
        if !self.skip(b'?') {
            return Some(false);
        }
        let named = usize::from(self.is(0, b'<'));
        if self.is(named, b'=') || self.is(named, b'!') {
            self.take(named + 1);
            return Some(true);
        }
        let end = if named == 1 { b'>' } else { b':' };
        let length = self.0.iter().position(|unit| *unit == u16::from(end));
        self.take(length.map_or(0, |length| length + 1));
        Some(false)
    }

    /// A set, `[...]`, without its brackets.
    fn set(&mut self) -> Option<Vec<u16>> {
        if !self.is(0, b'[') {
            return None;
        }
        let mut end = 1;
        while end < self.0.len() && !self.is(end, b']') {
            end += if self.is(end, b'\\') { 2 } else { 1 };
        }
        let inside = self.0.get(1..end).unwrap_or_default().to_vec();
        self.take(end + 1);
        Some(inside)
    }

    fn atom(&mut self) -> Atom {
        if let Some(set) = self.set() {
            // `[Gg]` is a spelling of one letter; a range, a negation or a longer set is a choice.
            return if is_spelling(&set) {
                Atom::exact(1)
            } else {
                Atom::CHOICE
            };
        }
        if self.skip(b'\\') {
            let Some(&escaped) = self.0.first() else {
                return Atom::exact(1);
            };
            let hex = |count: usize| {
                let digits = self.0.get(1..=count);
                digits.is_some_and(|digits| digits.iter().all(|unit| is_ascii(*unit, u8::is_ascii_hexdigit)))
            };
            let (length, atom) = match u8::try_from(escaped) {
                Ok(b'b' | b'B') => (1, Atom::exact(0)),
                Ok(b'x') if hex(2) => (3, Atom::exact(1)),
                Ok(b'u') if hex(4) => (5, Atom::exact(1)),
                Ok(b't' | b'n' | b'r' | b'f' | b'v') => (1, Atom::exact(1)),
                // A class such as `\w`, a back reference, or an escape this does not know.
                Ok(byte) if byte.is_ascii_alphanumeric() => (1, Atom::CHOICE),
                _ => (1, Atom::exact(1)),
            };
            self.take(length);
            return atom;
        }
        if self.skip(b'.') {
            return Atom::CHOICE;
        }
        self.take(1);
        Atom::exact(1)
    }

    /// The number at `at`, and how many digits it has.
    fn number(&self, at: usize) -> (usize, usize) {
        let digits = self
            .0
            .iter()
            .skip(at)
            .map_while(|unit| char::from(u8::try_from(*unit).ok()?).to_digit(10));
        digits.fold((0, 0), |(number, count): (usize, usize), digit| {
            (number.saturating_mul(10).saturating_add(digit as usize), count + 1)
        })
    }

    /// `*`, `+`, `?`, `{2}`, `{2,}` or `{2,3}`, lazy or not; once where there is none.
    fn times(&mut self) -> Times {
        let mut times = Times {
            least: 1,
            bounded: true,
        };
        if self.is(0, b'*') || self.is(0, b'+') || self.is(0, b'?') {
            times.least = usize::from(self.is(0, b'+'));
            times.bounded = self.is(0, b'?');
            self.take(1);
        } else if self.is(0, b'{') {
            let (least, first) = self.number(1);
            let comma = usize::from(self.is(1 + first, b','));
            let (_, second) = self.number(1 + first + comma);
            let end = 1 + first + comma + second;
            if first == 0 || !self.is(end, b'}') {
                return times;
            }
            times.least = least;
            times.bounded = comma == 0 || second > 0;
            self.take(end + 1);
        } else {
            return times;
        }
        self.skip(b'?');
        times
    }
}

/// Whether a set has one or two characters, each of them spelled out.
fn is_spelling(set: &[u16]) -> bool {
    let mut rest = Units(set);
    let mut characters = 0;
    if rest.is(0, b'^') {
        return false;
    }
    while !rest.0.is_empty() {
        let escaped = rest.skip(b'\\');
        let plain = |unit: &u16| {
            if escaped {
                !is_ascii(*unit, u8::is_ascii_alphanumeric)
            } else {
                *unit != u16::from(b'-')
            }
        };
        if !rest.0.first().is_some_and(plain) {
            return false;
        }
        rest.take(1);
        characters += 1;
    }
    (1..=2).contains(&characters)
}
