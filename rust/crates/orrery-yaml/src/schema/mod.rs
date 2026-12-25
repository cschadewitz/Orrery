//! Which text means which value, for YAML 1.2 and for a document that asks for 1.1 (`schema/`).

mod create;
mod scalar;
mod timestamp;

pub(crate) use scalar::ScalarView;

use crate::nodes::{Format, Node};
use crate::value::Value;
use std::cell::RefCell;
use std::rc::Rc;

pub(crate) const PREFIX: &str = "tag:yaml.org,2002:";
pub(crate) const STR: &str = "tag:yaml.org,2002:str";
pub(crate) const FLOAT: &str = "tag:yaml.org,2002:float";
pub(crate) const OMAP: &str = "tag:yaml.org,2002:omap";
pub(crate) const SET: &str = "tag:yaml.org,2002:set";

/// The version a document is read as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Version {
    V1_1,
    V1_2,
}

impl Version {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::V1_1 => "1.1",
            Self::V1_2 => "1.2",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Collection {
    Map,
    Seq,
}

impl Collection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Map => "map",
            Self::Seq => "seq",
        }
    }
}

/// Every tag object of the package. Those that end in `11` belong to YAML 1.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TagKind {
    Map,
    Seq,
    Str,
    Null,
    Bool,
    IntOct,
    Int,
    IntHex,
    FloatNan,
    FloatExp,
    Float,
    True11,
    False11,
    IntBin11,
    IntOct11,
    Int11,
    IntHex11,
    FloatExp11,
    Float11,
    Binary,
    Merge,
    Omap,
    Pairs,
    Set,
    IntTime,
    FloatTime,
    Timestamp,
}

use TagKind as T;

const CORE: [TagKind; 11] = [
    T::Map,
    T::Seq,
    T::Str,
    T::Null,
    T::Bool,
    T::IntOct,
    T::Int,
    T::IntHex,
    T::FloatNan,
    T::FloatExp,
    T::Float,
];

const YAML_1_1: [TagKind; 21] = [
    T::Map,
    T::Seq,
    T::Str,
    T::Null,
    T::True11,
    T::False11,
    T::IntBin11,
    T::IntOct11,
    T::Int11,
    T::IntHex11,
    T::FloatNan,
    T::FloatExp11,
    T::Float11,
    T::Binary,
    T::Merge,
    T::Omap,
    T::Pairs,
    T::Set,
    T::IntTime,
    T::FloatTime,
    T::Timestamp,
];

/// Tags a YAML 1.2 document can use when it names them.
const CORE_KNOWN: [TagKind; 6] = [T::Binary, T::Merge, T::Omap, T::Pairs, T::Set, T::Timestamp];

impl TagKind {
    /// The full tag.
    pub fn tag(self) -> &'static str {
        match self {
            T::Map => "tag:yaml.org,2002:map",
            T::Seq => "tag:yaml.org,2002:seq",
            T::Str => STR,
            T::Null => "tag:yaml.org,2002:null",
            T::Bool | T::True11 | T::False11 => "tag:yaml.org,2002:bool",
            T::IntOct | T::Int | T::IntHex | T::IntBin11 | T::IntOct11 | T::Int11 | T::IntHex11 | T::IntTime => {
                "tag:yaml.org,2002:int"
            }
            T::FloatNan | T::FloatExp | T::Float | T::FloatExp11 | T::Float11 | T::FloatTime => FLOAT,
            T::Binary => "tag:yaml.org,2002:binary",
            T::Merge => "tag:yaml.org,2002:merge",
            T::Omap => OMAP,
            T::Pairs => "tag:yaml.org,2002:pairs",
            T::Set => SET,
            T::Timestamp => "tag:yaml.org,2002:timestamp",
        }
    }

    pub fn collection(self) -> Option<Collection> {
        match self {
            T::Map | T::Set => Some(Collection::Map),
            T::Seq | T::Omap | T::Pairs => Some(Collection::Seq),
            _ => None,
        }
    }

    pub fn format(self) -> Option<Format> {
        match self {
            T::IntBin11 => Some(Format::Bin),
            T::FloatExp | T::FloatExp11 => Some(Format::Exp),
            T::IntHex | T::IntHex11 => Some(Format::Hex),
            T::IntOct | T::IntOct11 => Some(Format::Oct),
            T::IntTime | T::FloatTime => Some(Format::Time),
            _ => None,
        }
    }

    fn has_test(self) -> bool {
        self.collection().is_none() && !matches!(self, T::Str | T::Binary)
    }

    /// Whether this is the tag for a JavaScript value.
    pub fn identify(self, value: &Value) -> bool {
        let whole = || value.as_f64().is_some_and(orrery_js::number::is_integer);
        match self {
            T::Map | T::Seq | T::Pairs => false,
            T::Str => matches!(value, Value::String(_)),
            T::Null => value.is_nullish(),
            T::Bool => matches!(value, Value::Bool(_)),
            T::True11 => matches!(value, Value::Bool(true)),
            T::False11 => matches!(value, Value::Bool(false)),
            T::IntOct | T::IntHex => whole() && value.as_f64().is_some_and(|n| n >= 0.0),
            T::Int | T::IntBin11 | T::IntOct11 | T::Int11 | T::IntHex11 | T::IntTime => whole(),
            T::FloatNan | T::FloatExp | T::Float | T::FloatExp11 | T::Float11 | T::FloatTime => {
                matches!(value, Value::Number(_))
            }
            T::Binary => matches!(value, Value::Bytes(_)),
            T::Merge => matches!(value, Value::MergeKey) || value.as_str() == Some("<<"),
            T::Omap => matches!(value, Value::Map(_)),
            T::Set => matches!(value, Value::Set(_)),
            T::Timestamp => matches!(value, Value::Date(_)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Default {
    Always,
    /// For the keys of a map only.
    Key,
    Never,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Tag {
    pub kind: TagKind,
    pub default: Default,
    /// Whether its pattern is used. A known tag that a document pulled in has none.
    pub tested: bool,
}

impl Tag {
    fn standard(kind: TagKind) -> Self {
        let default = match kind {
            T::Merge => Default::Key,
            T::Binary | T::Omap | T::Pairs | T::Set => Default::Never,
            _ => Default::Always,
        };
        Self {
            kind,
            default,
            tested: kind.has_test(),
        }
    }

    pub fn is_default(&self) -> bool {
        self.default != Default::Never
    }

    pub fn test(&self, text: &str) -> bool {
        self.tested && self.kind.test(text)
    }
}

/// The tags a document can use. Each document has its own, because naming a known tag adds it.
#[derive(Debug)]
pub(crate) struct Schema {
    tags: RefCell<Vec<Tag>>,
    version: Version,
}

pub(crate) type SchemaRef = Rc<Schema>;

impl Schema {
    pub fn new(version: Version) -> SchemaRef {
        let kinds: &[TagKind] = match version {
            Version::V1_1 => &YAML_1_1,
            Version::V1_2 => &CORE,
        };
        Rc::new(Self {
            tags: RefCell::new(kinds.iter().map(|kind| Tag::standard(*kind)).collect()),
            version,
        })
    }

    pub fn version(&self) -> Version {
        self.version
    }

    fn known(&self, name: &str) -> Option<TagKind> {
        match self.version {
            Version::V1_1 => None,
            Version::V1_2 => CORE_KNOWN.into_iter().find(|kind| kind.tag() == name),
        }
    }

    /// The tag a collection names. `Err` has the known tag of that name, if there is one, which is
    /// for something else.
    pub fn collection_tag(&self, name: &str, expected: Collection) -> Result<TagKind, Option<TagKind>> {
        let is_match = |kind: TagKind| kind.tag() == name && kind.collection() == Some(expected);
        if let Some(tag) = self.tags.borrow().iter().find(|tag| is_match(tag.kind)) {
            return Ok(tag.kind);
        }
        match self.known(name) {
            Some(kind) if kind.collection() == Some(expected) => {
                self.tags.borrow_mut().push(Tag {
                    default: Default::Never,
                    ..Tag::standard(kind)
                });
                Ok(kind)
            }
            known => Err(known),
        }
    }

    /// The tag a scalar names.
    pub fn scalar_tag(&self, name: &str, value: &str) -> Option<TagKind> {
        {
            let tags = self.tags.borrow();
            let mut match_with_test = Vec::new();
            for tag in tags
                .iter()
                .filter(|tag| tag.kind.collection().is_none() && tag.kind.tag() == name)
            {
                if tag.is_default() && tag.tested {
                    match_with_test.push(tag);
                } else {
                    return Some(tag.kind);
                }
            }
            if let Some(tag) = match_with_test.iter().find(|tag| tag.test(value)) {
                return Some(tag.kind);
            }
        }
        let kind = self.known(name).filter(|kind| kind.collection().is_none())?;
        // Ensure that the known tag is available for stringifying,
        // but does not get used by default.
        self.tags.borrow_mut().push(Tag {
            kind,
            default: Default::Never,
            tested: false,
        });
        Some(kind)
    }

    /// The tag of a plain scalar, from its text.
    pub fn plain_tag(&self, value: &str, at_key: bool) -> TagKind {
        self.tags
            .borrow()
            .iter()
            .find(|tag| (tag.default == Default::Always || (at_key && tag.default == Default::Key)) && tag.test(value))
            .map_or(T::Str, |tag| tag.kind)
    }

    /// Whether text that should be a string would be read as something else.
    pub fn reads_as_other(&self, text: &str) -> bool {
        self.tags
            .borrow()
            .iter()
            .any(|tag| tag.is_default() && tag.kind != T::Str && tag.test(text))
    }

    /// Whether `<<` merges without a tag.
    pub fn merges_by_default(&self) -> bool {
        self.tags
            .borrow()
            .iter()
            .any(|tag| tag.kind == T::Merge && tag.is_default())
    }

    /// `findTagObject`, for a value that becomes a node.
    pub fn tag_for_value(&self, value: &Value) -> Option<Tag> {
        self.tags
            .borrow()
            .iter()
            .find(|tag| tag.kind.identify(value) && tag.kind.format().is_none())
            .copied()
    }

    /// `getTagObject`, for a node to be written. `Err` has the name of a value no tag is for.
    pub fn tag_for_node(&self, node: &Node) -> Result<Tag, &'static str> {
        let tags = self.tags.borrow();
        let named = node.meta().and_then(|meta| meta.tag.clone());
        let format = node.as_scalar().and_then(|scalar| scalar.borrow().format);
        if let Some(name) = named {
            let mut matches = tags.iter().filter(|tag| tag.kind.tag() == name);
            let first = matches.clone().next();
            if let Some(tag) = matches.find(|tag| tag.kind.format() == format).or(first) {
                return Ok(*tag);
            }
        }
        let kind = match node {
            Node::Map(_) => T::Map,
            Node::Seq(_) => T::Seq,
            Node::Scalar(scalar) => {
                let scalar = scalar.borrow();
                let mut matches: Vec<&Tag> = tags.iter().filter(|tag| tag.kind.identify(&scalar.value)).collect();
                if matches.len() > 1 && matches.iter().any(|tag| tag.tested) {
                    matches.retain(|tag| tag.tested);
                }
                return matches
                    .iter()
                    .find(|tag| tag.kind.format() == format)
                    .or_else(|| matches.iter().find(|tag| tag.kind.format().is_none()))
                    .map(|tag| **tag)
                    .ok_or(constructor_name(&scalar.value));
            }
            _ => return Err("undefined"),
        };
        Ok(Tag::standard(kind))
    }
}

fn constructor_name(value: &Value) -> &'static str {
    match value {
        Value::Undefined => "undefined",
        Value::Null => "null",
        Value::Bool(_) => "Boolean",
        Value::Number(_) => "Number",
        Value::String(_) => "String",
        Value::Array(_) => "Array",
        Value::Object(_) => "Object",
        Value::Date(_) => "Date",
        Value::Bytes(_) => "Buffer",
        Value::Set(_) => "Set",
        Value::Map(_) => "Map",
        Value::MergeKey => "Symbol",
    }
}
