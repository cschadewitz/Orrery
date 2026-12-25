//! The expression AST shared by the parser and the evaluator: one node kind per variant.

use std::rc::Rc;

use super::parser::with_stack;
use super::value::JsValue;

/// One expression node. `height` is the longest path to a leaf, kept so that evaluating and
/// dropping a tree never recurses deeper than [`MAX_HEIGHT`](super::parser::MAX_HEIGHT).
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub node: ExprNode,
    pub(crate) height: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprNode {
    Lit(Literal),
    Ident(Rc<str>),
    Member { obj: Rc<Expr>, prop: Rc<str> },
    Index { obj: Rc<Expr>, idx: Rc<Expr> },
    Call { name: Rc<str>, args: Vec<Expr> },
    Unary { op: UnaryOp, x: Rc<Expr> },
    Bin { op: BinOp, l: Rc<Expr>, r: Rc<Expr> },
    Cond { c: Rc<Expr>, a: Rc<Expr>, b: Rc<Expr> },
    List(Vec<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Null,
    Bool(bool),
    Number(f64),
    String(Rc<str>),
}

/// A long chain (`a + b + …`) is as deep as it is long, so dropping one recursively could use up
/// the stack.
impl Drop for Expr {
    fn drop(&mut self) {
        if self.height > 64 {
            let node = std::mem::replace(&mut self.node, ExprNode::Lit(Literal::Null));
            with_stack(|| drop(node));
        }
    }
}

impl Literal {
    pub fn to_value(&self) -> JsValue {
        match self {
            Literal::Null => JsValue::Null,
            Literal::Bool(b) => JsValue::Bool(*b),
            Literal::Number(n) => JsValue::Number(*n),
            Literal::String(s) => JsValue::String(s.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Neg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    And,
    Or,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    In,
    Contains,
    Matches,
    StartsWith,
    EndsWith,
}
