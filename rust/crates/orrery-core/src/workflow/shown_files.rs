//! What an agent's prompt puts in front of it of the run's files (#2770): read from `inputs`,
//! `artifacts` and `artifactsByKind` in the prompt's expressions, without running any of them.
//!
//! It goes by what an expression would print. A file's text, its front matter or the whole file count.
//! Its path, a comparison or a count do not. What depends on a value of the run, such as a condition or
//! a name picked while it runs, is a [`Sight::Maybe`]: this does not guess. A front matter field is taken to
//! have the type its use needs. It says what the prompt is written to hold, and nothing of what an agent
//! makes of it.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexSet;
use orrery_js::number;

use crate::expr::ast::{BinOp, ExprNode, Literal, UnaryOp};
use crate::expr::{Expr, parse_expression};
use crate::template::render::{Node, Nodes, parse_template};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Root {
    Inputs,
    Artifacts,
    ArtifactsByKind,
}

const ROOTS: [Root; 3] = [Root::Inputs, Root::Artifacts, Root::ArtifactsByKind];

impl Root {
    fn named(name: &str) -> Option<Self> {
        match name {
            "inputs" => Some(Self::Inputs),
            "artifacts" => Some(Self::Artifacts),
            "artifactsByKind" => Some(Self::ArtifactsByKind),
            _ => None,
        }
    }
}

/// Whether a prompt shows a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Sight {
    #[default]
    No,
    /// That cannot be told from the text.
    Maybe,
    /// Whenever there is such a file.
    Yes,
}

#[derive(Default)]
pub(super) struct ShownFiles {
    /// The names read from `inputs`, for whatever use.
    pub asked: IndexSet<Rc<str>>,
    seen: HashMap<(Root, Option<Rc<str>>), Sight>,
}

impl ShownFiles {
    pub fn of(&self, root: Root, name: &str) -> Sight {
        let seen = |name| self.seen.get(&(root, name)).copied().unwrap_or_default();
        seen(None).max(seen(Some(name.into())))
    }

    /// At most: of any file there is.
    pub fn any(&self) -> Sight {
        if ROOTS
            .iter()
            .any(|root| self.seen.get(&(*root, None)) == Some(&Sight::Yes))
        {
            return Sight::Yes;
        }
        match self.seen.is_empty() {
            true => Sight::No,
            false => Sight::Maybe,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Shape {
    /// A root itself.
    Map,
    /// A list of a root's files.
    Files,
    /// A name with its file.
    Pair,
    File,
    /// A file's content.
    Text,
    /// A file's front matter.
    Front,
    /// Something in a file's front matter.
    Field,
    /// Any of these.
    Some,
}

/// Something from the run's files that an expression can give.
#[derive(Clone, Debug)]
struct Part {
    root: Root,
    /// Without one: each of them, or one that is not known.
    name: Option<Rc<str>>,
    shape: Shape,
    sure: bool,
    /// How many of the conditions around it were left behind when a loop named it.
    from: usize,
}

impl Part {
    fn shaped(self, shape: Shape) -> Self {
        Self { shape, ..self }
    }

    fn sure_if(self, sure: bool) -> Self {
        Self {
            sure: self.sure && sure,
            ..self
        }
    }

    fn is_text(&self) -> bool {
        matches!(self.shape, Shape::Text | Shape::Field | Shape::Some)
    }
}

/// Deeper than this, an expression or a block is not read. An `a + b + …` is as deep as it is long.
const MAX_DEPTH: usize = 200;
const MAX_PARTS: usize = 100;

fn unsure(parts: Vec<Part>) -> impl Iterator<Item = Part> {
    parts.into_iter().map(|part| part.sure_if(false))
}

fn some(parts: Vec<Part>, sure: bool) -> Vec<Part> {
    let parts = parts.into_iter();
    parts.map(|part| part.shaped(Shape::Some).sure_if(sure)).collect()
}

/// As part of a longer text, where an object is only `[object Object]`.
fn in_text(mut parts: Vec<Part>) -> Vec<Part> {
    parts.retain(Part::is_text);
    parts
}

fn unknown() -> Vec<Part> {
    let part = |root| Part {
        root,
        name: None,
        shape: Shape::Some,
        sure: false,
        from: 0,
    };
    ROOTS.into_iter().map(part).collect()
}

/// Each once. Past a limit only their roots, since a loop can repeat a list that holds itself.
fn once(mut parts: Vec<Part>) -> Vec<Part> {
    let mut seen = HashSet::new();
    parts.retain(|part| seen.insert((part.root, part.name.clone(), part.shape, part.sure)));
    match parts.len() > MAX_PARTS {
        true => unknown(),
        false => parts,
    }
}

fn meets(condition: &[Part], part: &Part) -> bool {
    let mut files = condition.iter().filter(|file| file.root == part.root);
    files.any(|file| file.shape == Shape::Map || file.name == part.name)
}

fn under(condition: &[Part], parts: Vec<Part>) -> Vec<Part> {
    let parts = parts.into_iter();
    parts
        .map(|part| {
            let met = meets(condition, &part);
            part.sure_if(met)
        })
        .collect()
}

pub(super) fn shown_files(prompt: &str) -> ShownFiles {
    let mut reader = Reader::default();
    // The validator says what is wrong with one that does not parse.
    if let Ok(nodes) = parse_template(prompt) {
        reader.walk(&nodes);
    }
    reader.shown
}

#[derive(Default)]
struct Reader {
    shown: ShownFiles,
    loops: HashMap<String, Vec<Part>>,
    /// For each block around the text: the files it is there for, whenever there is one.
    around: Vec<Vec<Part>>,
}

impl Reader {
    fn settled(&self, part: &Part) -> bool {
        let around = self.around.get(part.from..).unwrap_or_default();
        part.sure && around.iter().all(|condition| meets(condition, part))
    }

    /// `key` of each. Without one, which is not known.
    fn get(&mut self, parts: Vec<Part>, key: Option<&str>) -> Vec<Part> {
        let parts = parts.into_iter();
        parts
            .filter_map(|part| {
                let known = key.is_some();
                match (part.shape, key) {
                    (Shape::Map, _) => {
                        if let (Root::Inputs, Some(key)) = (part.root, key) {
                            self.shown.asked.insert(key.into());
                        }
                        let name = key.map(Rc::from);
                        Some(Part { name, ..part }.shaped(Shape::File).sure_if(known))
                    }
                    (Shape::Files, Some("length")) => None,
                    (Shape::Files, _) => Some(part.shaped(Shape::File).sure_if(false)),
                    (Shape::Pair, None | Some("1")) => Some(part.shaped(Shape::File).sure_if(known)),
                    (Shape::File, None) => Some(part.shaped(Shape::Some).sure_if(false)),
                    (Shape::File, Some("content")) => Some(part.shaped(Shape::Text)),
                    (Shape::File, Some("data")) => Some(part.shaped(Shape::Front)),
                    (Shape::Front, _) => Some(part.shaped(Shape::Field)),
                    (Shape::Field, _) => Some(part.sure_if(key != Some("length"))),
                    (Shape::Some, _) => Some(part.sure_if(false)),
                    (Shape::Pair | Shape::File | Shape::Text, _) => None,
                }
            })
            .collect()
    }

    fn read(&mut self, e: &Expr, depth: usize) -> Vec<Part> {
        if depth > MAX_DEPTH {
            return unknown();
        }
        let next = depth + 1;
        match &e.node {
            ExprNode::Lit(_) => Vec::new(),
            ExprNode::Ident(name) => {
                if let Some(parts) = self.loops.get(&**name) {
                    return parts.clone();
                }
                let part = |root| Part {
                    root,
                    name: None,
                    shape: Shape::Map,
                    sure: true,
                    from: 0,
                };
                Root::named(name).map(part).into_iter().collect()
            }
            ExprNode::Member { obj, prop } => {
                let parts = self.read(obj, next);
                self.get(parts, Some(prop))
            }
            ExprNode::Index { obj, idx } => {
                let parts = self.read(obj, next);
                self.read(idx, next);
                let key = match &idx.node {
                    ExprNode::Lit(Literal::String(key)) => Some(key.to_string()),
                    ExprNode::Lit(Literal::Number(key)) => Some(number::to_string(*key)),
                    _ => None,
                };
                self.get(parts, key.as_deref())
            }
            ExprNode::List(items) => {
                let parts = items.iter().flat_map(|item| self.read(item, next)).collect();
                some(parts, true)
            }
            ExprNode::Unary { op, x } => {
                let parts = self.read(x, next);
                match op {
                    UnaryOp::Neg => some(in_text(parts), false),
                    UnaryOp::Not => Vec::new(),
                }
            }
            ExprNode::Cond { c, a, b } => {
                let condition = self.when(c, next);
                let mut parts = under(&condition, self.read(a, next));
                parts.extend(unsure(self.read(b, next)));
                parts
            }
            ExprNode::Bin { op: BinOp::And, l, r } => {
                let condition = self.when(l, next);
                under(&condition, self.read(r, next))
            }
            ExprNode::Bin { op, l, r } => {
                let mut parts = self.read(l, next);
                let right = self.read(r, next);
                match op {
                    BinOp::Or => {
                        parts.extend(unsure(right));
                        parts
                    }
                    BinOp::Add => {
                        parts.extend(right);
                        in_text(parts)
                    }
                    BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                        parts.extend(right);
                        some(in_text(parts), false)
                    }
                    _ => Vec::new(),
                }
            }
            ExprNode::Call { name, args } => {
                let parts = args.iter().map(|arg| self.read(arg, next)).collect();
                self.call(name, args, parts)
            }
        }
    }

    fn call(&mut self, name: &str, args: &[Expr], parts: Vec<Vec<Part>>) -> Vec<Part> {
        let mut parts = parts.into_iter();
        let mut first = parts.next().unwrap_or_default();
        match name {
            // These tell something about a value and not the value.
            "len" | "exists" | "empty" | "bool" | "count" | "all" | "any" | "keys" | "range" => Vec::new(),
            "default" => {
                first.extend(unsure(parts.flatten().collect()));
                first
            }
            "str" | "json" => some(first, true),
            "lower" | "upper" | "trim" => in_text(first),
            "values" => {
                first.retain(|part| part.shape != Shape::Text);
                let of = |part: Part| match part.shape {
                    Shape::Map => part.shaped(Shape::Files),
                    _ => part.shaped(Shape::Some),
                };
                first.into_iter().map(of).collect()
            }
            "join" => {
                let of = |part: Part| {
                    let field = part.shape == Shape::Field;
                    part.sure_if(field)
                };
                in_text(first).into_iter().map(of).collect()
            }
            "pluck" => {
                let key = match args.get(1).map(|arg| &arg.node) {
                    Some(ExprNode::Lit(Literal::String(key))) => Some(&**key),
                    _ => None,
                };
                let of = |part: Part| match part.shape {
                    Shape::Files => self.get(vec![part.shaped(Shape::File)], key),
                    _ => some(vec![part], false),
                };
                first.into_iter().flat_map(of).collect()
            }
            "first" | "last" => {
                let of = |part: Part| match part.shape {
                    Shape::Files => part.shaped(Shape::File).sure_if(false),
                    _ => part.shaped(Shape::Some).sure_if(false),
                };
                first.into_iter().map(of).collect()
            }
            _ => {
                first.extend(parts.flatten());
                some(first, false)
            }
        }
    }

    /// What `e`, as a condition, is true for by being there: `inputs.x`, `exists(inputs.x)`,
    /// `!empty(inputs.x)`.
    fn when(&mut self, e: &Expr, depth: usize) -> Vec<Part> {
        let asked = match &e.node {
            ExprNode::Call { name, args } if &**name == "exists" => args.first(),
            ExprNode::Unary { op: UnaryOp::Not, x } => match &x.node {
                ExprNode::Call { name, args } if &**name == "empty" => args.first(),
                _ => None,
            },
            _ => None,
        };
        let mut parts = self.read(asked.unwrap_or(e), depth);
        parts.retain(|part| matches!(part.shape, Shape::Map | Shape::File | Shape::Text) && self.settled(part));
        parts
    }

    /// What a loop over `part` names each time. An object gives pairs of a key and its value.
    fn each(&self, part: Part) -> Option<Part> {
        let sure = self.settled(&part);
        let from = self.around.len() + 1;
        let item = Part { sure, from, ..part };
        match item.shape {
            Shape::Map => Some(item.shaped(Shape::Pair)),
            Shape::Files => Some(item.shaped(Shape::File)),
            Shape::Field => Some(item),
            Shape::Text => None,
            _ => Some(item.shaped(Shape::Some).sure_if(false)),
        }
    }

    /// Nothing for one that does not parse: the validator says what is wrong with it.
    fn parsed(&mut self, src: &str) -> Vec<Part> {
        parse_expression(src).map_or_else(|_| Vec::new(), |e| self.read(&e, 0))
    }

    fn print(&mut self, parts: Vec<Part>) {
        for part in parts {
            let sight = match self.settled(&part) {
                true => Sight::Yes,
                false => Sight::Maybe,
            };
            let seen = self.shown.seen.entry((part.root, part.name)).or_default();
            *seen = sight.max(*seen);
        }
    }

    fn block(&mut self, nodes: &Nodes, condition: Vec<Part>) {
        self.around.push(condition);
        match self.around.len() > MAX_DEPTH {
            true => self.print(unknown()),
            false => self.walk(nodes),
        }
        self.around.pop();
    }

    fn walk(&mut self, nodes: &Nodes) {
        for node in &nodes.0 {
            match node {
                Node::Text(_) => {}
                Node::Expr(src) => {
                    let parts = self.parsed(src);
                    self.print(parts);
                }
                // The text of a partial is not read here.
                Node::Partial(_) => self.print(unknown()),
                Node::If { cond, then, otherwise } => {
                    let condition = parse_expression(cond).map_or_else(|_| Vec::new(), |e| self.when(&e, 0));
                    self.block(then, condition);
                    self.block(otherwise, Vec::new());
                }
                Node::Each {
                    src,
                    item_var,
                    index_var,
                    body,
                } => {
                    let items = self.parsed(src).into_iter();
                    let items = once(items.filter_map(|part| self.each(part)).collect());
                    let before = self.loops.clone();
                    self.loops.insert(item_var.clone(), items);
                    if let Some(index) = index_var {
                        self.loops.insert(index.clone(), Vec::new());
                    }
                    self.block(body, Vec::new());
                    self.loops = before;
                }
            }
        }
    }
}
