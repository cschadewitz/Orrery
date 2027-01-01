//! The functions a schema calls: the bodies of `refine`, `superRefine`, `transform`, `preprocess` and
//! `error`. The graph names each one, and a crate's list has the Rust for it.

use std::borrow::Cow;
use std::collections::BTreeMap;

use orrery_js::json::Value;

use crate::graph::{Graph, Schema};
use crate::issue::{Detail, RawIssue, Segment};

/// A function a schema calls, in Rust.
///
/// `name` is where the TypeScript is, without `packages/`: `core/src/model/run.ts#GateSchema`, and
/// `.2` after it for the second one there. `hash` is of its source when it was ported. Both are in the
/// list that [`Graph::unwritten`] gives.
#[derive(Debug, Clone, Copy)]
pub struct Function {
    pub name: &'static str,
    pub hash: &'static str,
    pub body: Body,
}

/// A value of `undefined` reaches a body as [`Exotic::Undefined`](orrery_js::json::Exotic). Only a schema that
/// accepts `undefined`, such as `z.custom` or `z.unknown`, can give it one.
#[derive(Debug, Clone, Copy)]
pub enum Body {
    /// `refine` and `z.custom`.
    Is(fn(&Value) -> bool),
    /// The same, for one that uses a value from the function around it.
    IsGiven(fn(&Value, &Given) -> bool),
    /// `superRefine`.
    Issues(fn(&Value, &mut RefineCtx)),
    /// `transform` and `preprocess`.
    Transform(fn(Value, &mut RefineCtx) -> Value),
    /// `error`, given the input. `None` leaves the message to the next one that has any.
    Error(fn(&Value) -> Option<String>),
}

impl Function {
    pub const fn is(name: &'static str, hash: &'static str, body: fn(&Value) -> bool) -> Self {
        let body = Body::Is(body);
        Self { name, hash, body }
    }

    pub const fn is_given(name: &'static str, hash: &'static str, body: fn(&Value, &Given) -> bool) -> Self {
        let body = Body::IsGiven(body);
        Self { name, hash, body }
    }

    pub const fn issues(name: &'static str, hash: &'static str, body: fn(&Value, &mut RefineCtx)) -> Self {
        let body = Body::Issues(body);
        Self { name, hash, body }
    }

    pub const fn transform(name: &'static str, hash: &'static str, body: fn(Value, &mut RefineCtx) -> Value) -> Self {
        let body = Body::Transform(body);
        Self { name, hash, body }
    }

    pub const fn error(name: &'static str, hash: &'static str, body: fn(&Value) -> Option<String>) -> Self {
        let body = Body::Error(body);
        Self { name, hash, body }
    }
}

/// A call of a function in a schema.
#[derive(Debug, Clone)]
pub struct Call {
    pub name: String,
    pub given: Given,
    pub(crate) function: Option<&'static Function>,
}

impl Call {
    pub(crate) fn new(graph: &'static Graph, name: String, given: Given) -> Self {
        let function = graph.function(&name);
        Self { name, given, function }
    }

    pub(crate) fn to(function: &'static Function, given: &[(&str, Value)]) -> Self {
        let given = given
            .iter()
            .map(|(name, value)| ((*name).to_owned(), GivenValue::Value(value.clone())));
        Self {
            name: function.name.to_owned(),
            given: Given(given.collect()),
            function: Some(function),
        }
    }

    pub(crate) fn body(&self) -> Option<Body> {
        self.function.map(|function| function.body)
    }

    /// Nothing gets past a check that is not there.
    pub(crate) fn unwritten(&self) -> RawIssue {
        RawIssue {
            go_on: Some(false),
            ..RawIssue::custom(format!(
                "nothing is accepted here yet: the Rust for the check {} is missing or of another kind",
                self.name
            ))
        }
    }
}

/// What a function takes from the function around it, such as the limit given to a schema factory.
#[derive(Debug, Clone, Default)]
pub struct Given(pub(crate) BTreeMap<String, GivenValue>);

#[derive(Debug, Clone)]
pub(crate) enum GivenValue {
    Value(Value),
    Schema(Schema),
}

impl Given {
    pub fn value(&self, name: &str) -> &Value {
        match self.0.get(name) {
            Some(GivenValue::Value(value)) => value,
            _ => &Value::Null,
        }
    }

    pub fn schema(&self, name: &str) -> Option<&Schema> {
        match self.0.get(name) {
            Some(GivenValue::Schema(schema)) => Some(schema),
            _ => None,
        }
    }
}

/// What `superRefine` and `transform` give their function: the issues it adds.
///
/// Zod writes an issue's keys in the order the TypeScript had them, and an error's text has them all.
/// So there are two forms with a path. Take the one with the order of the source.
#[derive(Debug, Default)]
pub struct RefineCtx {
    pub(crate) issues: Vec<RawIssue>,
    pub(crate) given: Given,
    pub(crate) go_on: Option<bool>,
}

impl RefineCtx {
    pub fn new() -> Self {
        Self {
            go_on: Some(true),
            ..Self::default()
        }
    }

    pub(crate) fn with(given: &Given, go_on: Option<bool>) -> Self {
        Self {
            issues: Vec::new(),
            given: given.clone(),
            go_on,
        }
    }

    /// `ctx.addIssue({ code: "custom", path, message })`
    pub fn add_issue<P>(&mut self, path: P, message: impl Into<String>)
    where
        P: IntoIterator,
        P::Item: Into<Segment>,
    {
        self.add(path, message, false);
    }

    /// `ctx.addIssue({ code: "custom", message, path })`
    pub fn add_issue_message_first<P>(&mut self, message: impl Into<String>, path: P)
    where
        P: IntoIterator,
        P::Item: Into<Segment>,
    {
        self.add(path, message, true);
    }

    /// `ctx.addIssue({ code: "custom", message })`
    pub fn add_message(&mut self, message: impl Into<String>) {
        self.add::<[Segment; 0]>([], message, true);
    }

    /// `ctx.addIssue({ code: "custom", message, params })`
    pub fn add_message_with_params(&mut self, message: impl Into<String>, params: Value) {
        self.add::<[Segment; 0]>([], message, true);
        if let Some(RawIssue {
            detail: Detail::Custom { params: place, .. },
            ..
        }) = self.issues.last_mut()
        {
            *place = Some(params);
        }
    }

    fn add<P>(&mut self, path: P, message: impl Into<String>, message_first: bool)
    where
        P: IntoIterator,
        P::Item: Into<Segment>,
    {
        self.issues.push(RawIssue {
            detail: Detail::Custom {
                message_first,
                params: None,
            },
            path: path.into_iter().map(Into::into).collect(),
            message: Some(message.into()).filter(|text: &String| !text.is_empty()),
            received: Cow::Borrowed(""),
            go_on: self.go_on,
        });
    }

    /// What the function takes from the function around it.
    pub fn given(&self) -> &Given {
        &self.given
    }

    /// The paths and messages so far, for a test of one function by itself.
    pub fn found(&self) -> Vec<(Vec<Segment>, &str)> {
        self.issues
            .iter()
            .map(|issue| (issue.path.clone(), issue.message.as_deref().unwrap_or_default()))
            .collect()
    }
}
