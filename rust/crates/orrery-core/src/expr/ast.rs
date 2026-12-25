//! The expression AST shared by the parser and the evaluator: one node kind per variant.

use std::rc::Rc;

use super::value::JsValue;

/// One expression node. `height` is the longest path to a leaf: how much stack Node would need.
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

/// A long chain (`a + b + …`) is as deep as it is long, on its left. Dropped from the outside in, it
/// does not use up the stack.
impl Drop for Expr {
    fn drop(&mut self) {
        if self.height <= 64 {
            return;
        }
        let mut next = self.node.take_left();
        while let Some(left) = next {
            next = Rc::into_inner(left).and_then(|mut left| left.node.take_left());
        }
    }
}

impl ExprNode {
    /// What a chain hangs on: the operand or object at its left. A `null` takes its place.
    fn take_left(&mut self) -> Option<Rc<Expr>> {
        match self {
            ExprNode::Member { obj: left, .. } | ExprNode::Index { obj: left, .. } | ExprNode::Bin { l: left, .. } => {
                let nothing = Expr {
                    node: ExprNode::Lit(Literal::Null),
                    height: 1,
                };
                Some(std::mem::replace(left, Rc::new(nothing)))
            }
            _ => None,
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
