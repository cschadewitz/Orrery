//! Makes nodes of JavaScript values (`doc/createNode.js`).

use super::{Default, OMAP, SET, Schema, SchemaRef, Tag, TagKind};
use crate::error::Error;
use crate::nodes::{
    Key, MapData, MapKind, Meta, Node, Pair, Scalar, ScalarData, SeqData, SeqKind, YamlMap, YamlSeq, check_length,
};
use crate::value::{Object, Value};

fn scalar(value: Value) -> Node {
    Scalar::new(ScalarData {
        value,
        ..ScalarData::default()
    })
    .into()
}

fn tagged(tag: &str) -> Meta {
    Meta {
        tag: Some(tag.to_owned()),
        ..Meta::default()
    }
}

fn ordered_map(pairs: Vec<Pair>) -> YamlSeq {
    YamlSeq::new(SeqData {
        items: pairs.into_iter().map(|pair| Node::Pair(Box::new(pair))).collect(),
        kind: SeqKind::OrderedMap,
        meta: tagged(OMAP),
        ..SeqData::default()
    })
}

impl Schema {
    pub(crate) fn map(self: &SchemaRef, items: Vec<Pair>) -> YamlMap {
        YamlMap::new(MapData {
            items,
            schema: Some(self.clone()),
            ..MapData::default()
        })
    }

    pub(crate) fn seq(self: &SchemaRef, items: Vec<Node>) -> YamlSeq {
        YamlSeq::new(SeqData {
            items,
            schema: Some(self.clone()),
            ..SeqData::default()
        })
    }

    pub(crate) fn create_pair(self: &SchemaRef, key: Value, value: Value) -> Pair {
        Pair::new(self.create_node(key), self.create_node(value))
    }

    pub(crate) fn create_node(self: &SchemaRef, value: Value) -> Node {
        self.create_tagged_node(value).0
    }

    /// A node, and the tag that was found for the value.
    pub(crate) fn create_tagged_node(self: &SchemaRef, value: Value) -> (Node, Option<Tag>) {
        let tag = self.tag_for_value(&value);
        let Some(tag) = tag else {
            let node = match value {
                Value::Date(_) => scalar(value.to_json().map_or(Value::Undefined, Value::from)),
                Value::Bytes(bytes) => {
                    let mut json = Object::new();
                    json.insert("type", "Buffer");
                    json.insert("data", bytes.into_iter().map(u32::from).collect::<Vec<_>>());
                    self.create_node(json.into())
                }
                Value::Map(entries) => {
                    let entries = entries.into_iter().filter(|(_, value)| !value.is_undefined());
                    self.map(entries.map(|(key, value)| self.create_pair(key, value)).collect())
                        .into()
                }
                Value::Object(entries) => {
                    let entries = entries.into_iter().filter(|(_, value)| !value.is_undefined());
                    self.map(
                        entries
                            .map(|(key, value)| self.create_pair(key.into(), value))
                            .collect(),
                    )
                    .into()
                }
                Value::Array(items) | Value::Set(items) => self
                    .seq(items.into_iter().map(|item| self.create_node(item)).collect())
                    .into(),
                value => return (scalar(value), None),
            };
            return (node, None);
        };
        let node = match (tag.kind, value) {
            (TagKind::Null, _) => scalar(Value::Null),
            (TagKind::Omap, Value::Map(entries)) => ordered_map(
                entries
                    .into_iter()
                    .map(|(key, value)| self.create_pair(key, value))
                    .collect(),
            )
            .into(),
            (TagKind::Set, Value::Set(items)) => YamlMap::new(MapData {
                items: items
                    .into_iter()
                    .map(|item| self.create_pair(item, Value::Null))
                    .collect(),
                kind: MapKind::Set,
                meta: tagged(SET),
                schema: Some(self.clone()),
                ..MapData::default()
            })
            .into(),
            (_, value) => scalar(value),
        };
        if tag.default == Default::Never
            && let Some(mut meta) = node.meta_mut()
        {
            meta.tag = Some(tag.kind.tag().to_owned());
        }
        (node, Some(tag))
    }

    /// `collectionFromPath`: the collections a path needs, with `value` at its end.
    pub(crate) fn collection_from_path(self: &SchemaRef, path: &[Key], value: Node) -> Result<Node, Error> {
        // A document with the ordered map tag makes every new map one.
        let ordered = self.tag_for_value(&Value::Map(Vec::new())).is_some();
        let as_node = |node: Node| match node {
            Node::Raw(value) => self.create_node(value),
            node => node,
        };
        path.iter().rev().try_fold(value, |value, key| {
            if let Some(index) = key.as_new_index() {
                check_length(index)?;
                let mut items: Vec<Node> = (0..index).map(|_| scalar(Value::Null)).collect();
                items.push(as_node(value));
                return Ok(self.seq(items).into());
            }
            if !ordered && matches!(value, Node::Raw(Value::Undefined)) {
                return Ok(self.map(Vec::new()).into());
            }
            let pair = Pair::new(self.create_node(key.into()), as_node(value));
            Ok(if ordered {
                ordered_map(vec![pair]).into()
            } else {
                self.map(vec![pair]).into()
            })
        })
    }
}
