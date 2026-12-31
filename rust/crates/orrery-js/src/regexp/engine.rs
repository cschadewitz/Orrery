//! A compiled pattern, run by the one of the engine's two matchers that is right for it.
//!
//! The usual one keeps one count for each repeated group. When a group is repeated within another it loses
//! the count of the round before, so that going back to that round repeats too often: `(?:(?:a?)?)*x` never
//! ends on `a`, and uses up the memory. The other matcher copies all of its state at each choice. It is
//! slower and right, so such patterns are given to it.

use std::ops::Range;

use regress::backends::{PikeVMExecutor, find};
use regress::{Error, Match, Regex};

use super::tokens::repeats_a_repetition;
use crate::string;

#[derive(Clone)]
pub(super) struct Engine {
    regex: Regex,
    copies: bool,
    unicode: bool,
}

impl Engine {
    /// `flags` are JavaScript's.
    pub fn new(pattern: &[u32], flags: &str) -> Result<Self, Error> {
        let nested = flags.contains('v');
        let copies = repeats_a_repetition(pattern, nested);
        // Halves of characters are looked for in a text, which has stand-ins for them.
        let stand_in = |element: &u32| match u16::try_from(*element) {
            Ok(unit @ 0xd800..0xe000) if copies => {
                string::from_units(&[unit]).chars().next().map_or(*element, u32::from)
            }
            _ => *element,
        };
        let pattern: Vec<u32> = pattern.iter().map(stand_in).collect();
        // By `v` alone the engine would compare letters as without a flag.
        let flags = if nested { format!("{flags}u") } else { flags.to_owned() };
        Ok(Self {
            // The engine keeps a copy of what is to come at each `{`, which must not be the whole rest of a list.
            regex: Regex::from_unicode(pattern.iter().copied(), &*flags)?,
            copies,
            unicode: flags.contains('u'),
        })
    }

    /// The matches from byte `from` of a text, in bytes.
    pub fn in_text<'a>(&'a self, text: &'a str, from: usize) -> Box<dyn Iterator<Item = Match> + 'a> {
        if self.copies {
            Box::new(find::<PikeVMExecutor<'_, '_>>(&self.regex, text, from))
        } else {
            Box::new(self.regex.find_from(text, from))
        }
    }

    /// The matches from unit `from` of a text, in units.
    pub fn in_units(&self, units: &[u16], from: usize) -> Vec<Match> {
        if !self.copies {
            return if self.unicode {
                self.regex.find_from_utf16(units, from).collect()
            } else {
                self.regex.find_from_ucs2(units, from).collect()
            };
        }
        // As a text in which each character is what the pattern takes for one: with the flag a whole
        // character, else a unit.
        let text: String = if self.unicode {
            string::from_units(units)
        } else {
            units.iter().map(|unit| string::from_units(&[*unit])).collect()
        };
        // Where in the text each unit begins.
        let mut bytes = Vec::with_capacity(units.len() + 1);
        for (at, char) in text.char_indices() {
            bytes.push(at);
            if self.unicode && string::len(char.encode_utf8(&mut [0; 4])) == 2 {
                bytes.push(at);
            }
        }
        bytes.push(text.len());
        let unit = |byte: usize| bytes.partition_point(|at| *at < byte);
        let in_units = |range: &Range<usize>| unit(range.start)..unit(range.end);
        let Some(from) = bytes.get(from) else {
            return Vec::new();
        };
        let found = find::<PikeVMExecutor<'_, '_>>(&self.regex, &text, *from);
        found
            .map(|mut found| {
                found.range = in_units(&found.range);
                for capture in found.captures.iter_mut().flatten() {
                    *capture = in_units(capture);
                }
                found
            })
            .collect()
    }
}
