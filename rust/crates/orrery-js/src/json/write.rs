use super::array_index;
use crate::string::{as_surrogate, from_pair};
use serde::ser::{self, Serialize};
use std::fmt;

pub(super) fn write<T: Serialize + ?Sized>(value: &T, indent: &str) -> String {
    let mut writer = Writer {
        out: String::new(),
        indent: indent.to_owned(),
        depth: 0,
    };
    match value.serialize(&mut writer) {
        Ok(()) => writer.out,
        Err(error) => panic!("a type could not be written as JSON: {error}"),
    }
}

pub(super) fn string(out: &mut String, text: &str) {
    out.push('"');
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        let escape = match byte {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            0x08 => "\\b",
            0x0c => "\\f",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0..=0x1f => "",
            // U+100000 and up: the only lead byte a stand-in for a lone surrogate can have.
            0xf4 => {
                let half = |at: usize| text[at..].chars().next().and_then(as_surrogate);
                if let Some(unit) = half(at) {
                    out.push_str(&text[start..at]);
                    match half(at + 4) {
                        // Two halves that were cut apart and put side by side again are one character.
                        Some(low) if unit < 0xdc00 && low >= 0xdc00 => {
                            out.push(from_pair(unit, low));
                            at += 4;
                        }
                        _ => out.push_str(&format!("\\u{unit:04x}")),
                    }
                    start = at + 4;
                }
                at += 4;
                continue;
            }
            _ => {
                at += 1;
                continue;
            }
        };
        out.push_str(&text[start..at]);
        if escape.is_empty() {
            out.push_str(&format!("\\u{byte:04x}"));
        } else {
            out.push_str(escape);
        }
        at += 1;
        start = at;
    }
    out.push_str(&text[start..]);
    out.push('"');
}

#[derive(Debug)]
pub(super) struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl ser::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

struct Writer {
    out: String,
    /// Before each line, once for each level. Empty: it is all one line.
    indent: String,
    depth: usize,
}

impl Writer {
    fn line(&mut self) {
        if !self.indent.is_empty() {
            self.out.push('\n');
            self.out.extend(std::iter::repeat_n(self.indent.as_str(), self.depth));
        }
    }

    fn colon(&mut self) {
        self.out.push_str(if self.indent.is_empty() { ":" } else { ": " });
    }

    fn float(&mut self, value: f64) {
        if value.is_finite() {
            self.out.push_str(ryu_js::Buffer::new().format_finite(value));
        } else {
            self.out.push_str("null");
        }
    }
}

/// An array or object being written. For a map, `entries` holds where each entry begins, because
/// array-index keys have to be moved to the front once all are known.
struct Compound<'a> {
    writer: &'a mut Writer,
    close: &'static str,
    empty: bool,
    entries: Vec<(Option<u32>, usize)>,
    indexed: bool,
    exotic: bool,
    start: usize,
    outer: bool,
}

impl<'a> Compound<'a> {
    fn new(writer: &'a mut Writer, open: &str, close: &'static str) -> Self {
        writer.out.push_str(open);
        writer.depth += 1;
        let start = writer.out.len();
        Self {
            writer,
            close,
            empty: true,
            entries: Vec::new(),
            indexed: false,
            exotic: false,
            start,
            outer: false,
        }
    }

    /// `{"Variant":` around a compound, as serde writes an externally tagged variant.
    fn variant(writer: &'a mut Writer, variant: &str, open: &str, close: &'static str) -> Self {
        writer.out.push('{');
        writer.depth += 1;
        writer.line();
        string(&mut writer.out, variant);
        writer.colon();
        Self {
            outer: true,
            ..Self::new(writer, open, close)
        }
    }

    fn next(&mut self) {
        if !self.empty {
            self.writer.out.push(',');
        }
        self.empty = false;
        self.writer.line();
    }

    fn key(&mut self, key: &str) {
        let index = array_index(key);
        self.indexed |= index.is_some();
        self.exotic |= key == super::exotic::KEY.as_str();
        self.entries.push((index, self.writer.out.len()));
        self.next();
        string(&mut self.writer.out, key);
        self.writer.colon();
    }

    fn finish(self) {
        if self.exotic && self.entries.len() == 1 {
            self.writer.depth -= 1;
            let body = self.writer.out.split_off(self.start);
            self.writer.out.pop();
            // An object with a class is told as its name, its JSON and what it holds.
            let told = super::parse(&format!("{{{body}}}")).ok();
            let json = told.and_then(|told| told.as_object()?.values().next()?.get(1).cloned());
            // No key or value of this kind fails to be written.
            let _ = json.unwrap_or(super::Value::Null).serialize(&mut *self.writer);
            return;
        }
        if self.indexed {
            let body = self.writer.out.split_off(self.start);
            let ends = self
                .entries
                .iter()
                .skip(1)
                .map(|(_, at)| *at)
                .chain([self.start + body.len()]);
            let mut entries: Vec<(Option<u32>, &str)> = self
                .entries
                .iter()
                .zip(ends)
                .map(|((index, from), to)| (*index, body[from - self.start..to - self.start].trim_start_matches(',')))
                .collect();
            entries.sort_by_key(|(index, _)| index.map_or(u64::MAX, u64::from));
            for (position, (_, text)) in entries.iter().enumerate() {
                if position > 0 {
                    self.writer.out.push(',');
                }
                self.writer.out.push_str(text);
            }
        }
        self.writer.depth -= 1;
        if !self.empty {
            self.writer.line();
        }
        self.writer.out.push_str(self.close);
        if self.outer {
            self.writer.depth -= 1;
            self.writer.line();
            self.writer.out.push('}');
        }
    }
}

impl<'a> ser::Serializer for &'a mut Writer {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Compound<'a>;
    type SerializeTuple = Compound<'a>;
    type SerializeTupleStruct = Compound<'a>;
    type SerializeTupleVariant = Compound<'a>;
    type SerializeMap = Compound<'a>;
    type SerializeStruct = Compound<'a>;
    type SerializeStructVariant = Compound<'a>;

    fn serialize_bool(self, value: bool) -> Result<(), Error> {
        self.out.push_str(if value { "true" } else { "false" });
        Ok(())
    }

    fn serialize_i8(self, value: i8) -> Result<(), Error> {
        self.serialize_i64(value.into())
    }

    fn serialize_i16(self, value: i16) -> Result<(), Error> {
        self.serialize_i64(value.into())
    }

    fn serialize_i32(self, value: i32) -> Result<(), Error> {
        self.serialize_i64(value.into())
    }

    fn serialize_i64(self, value: i64) -> Result<(), Error> {
        if value.unsigned_abs() <= crate::number::MAX_SAFE_INTEGER as u64 {
            self.out.push_str(&value.to_string());
        } else {
            self.float(value as f64);
        }
        Ok(())
    }

    fn serialize_u8(self, value: u8) -> Result<(), Error> {
        self.serialize_u64(value.into())
    }

    fn serialize_u16(self, value: u16) -> Result<(), Error> {
        self.serialize_u64(value.into())
    }

    fn serialize_u32(self, value: u32) -> Result<(), Error> {
        self.serialize_u64(value.into())
    }

    fn serialize_u64(self, value: u64) -> Result<(), Error> {
        if value <= crate::number::MAX_SAFE_INTEGER as u64 {
            self.out.push_str(&value.to_string());
        } else {
            self.float(value as f64);
        }
        Ok(())
    }

    fn serialize_f32(self, value: f32) -> Result<(), Error> {
        self.float(value.into());
        Ok(())
    }

    fn serialize_f64(self, value: f64) -> Result<(), Error> {
        self.float(value);
        Ok(())
    }

    fn serialize_char(self, value: char) -> Result<(), Error> {
        self.serialize_str(value.encode_utf8(&mut [0; 4]))
    }

    fn serialize_str(self, value: &str) -> Result<(), Error> {
        string(&mut self.out, value);
        Ok(())
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<(), Error> {
        use ser::SerializeSeq;
        let mut seq = self.serialize_seq(Some(value.len()))?;
        for byte in value {
            seq.serialize_element(byte)?;
        }
        SerializeSeq::end(seq)
    }

    fn serialize_none(self) -> Result<(), Error> {
        self.serialize_unit()
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), Error> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), Error> {
        self.out.push_str("null");
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<(), Error> {
        self.serialize_unit()
    }

    fn serialize_unit_variant(self, _: &'static str, _: u32, variant: &'static str) -> Result<(), Error> {
        self.serialize_str(variant)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, value: &T) -> Result<(), Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        let mut map = Compound::new(self, "{", "}");
        map.key(variant);
        value.serialize(&mut *map.writer)?;
        map.finish();
        Ok(())
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Compound<'a>, Error> {
        Ok(Compound::new(self, "[", "]"))
    }

    fn serialize_tuple(self, len: usize) -> Result<Compound<'a>, Error> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(self, _: &'static str, len: usize) -> Result<Compound<'a>, Error> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Compound<'a>, Error> {
        Ok(Compound::variant(self, variant, "[", "]"))
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Compound<'a>, Error> {
        Ok(Compound::new(self, "{", "}"))
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Compound<'a>, Error> {
        Ok(Compound::new(self, "{", "}"))
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Compound<'a>, Error> {
        Ok(Compound::variant(self, variant, "{", "}"))
    }
}

macro_rules! elements {
    ($($trait:ident :: $method:ident),*) => {$(
        impl ser::$trait for Compound<'_> {
            type Ok = ();
            type Error = Error;

            fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
                self.next();
                value.serialize(&mut *self.writer)
            }

            fn end(self) -> Result<(), Error> {
                self.finish();
                Ok(())
            }
        }
    )*};
}

elements!(
    SerializeSeq::serialize_element,
    SerializeTuple::serialize_element,
    SerializeTupleStruct::serialize_field,
    SerializeTupleVariant::serialize_field
);

macro_rules! fields {
    ($($trait:ident),*) => {$(
        impl ser::$trait for Compound<'_> {
            type Ok = ();
            type Error = Error;

            fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Result<(), Error> {
                self.key(key);
                value.serialize(&mut *self.writer)
            }

            fn end(self) -> Result<(), Error> {
                self.finish();
                Ok(())
            }
        }
    )*};
}

fields!(SerializeStruct, SerializeStructVariant);

impl ser::SerializeMap for Compound<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Error> {
        // A string, a unit variant or a number: whatever it writes, unquoted, is the property name.
        let written = write(key, "");
        let name = match super::parse(&written) {
            Ok(serde_json::Value::String(name)) => name,
            Ok(serde_json::Value::Number(_) | serde_json::Value::Bool(_)) => written,
            _ => return Err(Error("an object's key must be a string".to_owned())),
        };
        self.key(&name);
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        value.serialize(&mut *self.writer)
    }

    fn serialize_entry<K: Serialize + ?Sized, V: Serialize + ?Sized>(
        &mut self,
        key: &K,
        value: &V,
    ) -> Result<(), Error> {
        self.serialize_key(key)?;
        self.serialize_value(value)
    }

    fn end(self) -> Result<(), Error> {
        self.finish();
        Ok(())
    }
}
