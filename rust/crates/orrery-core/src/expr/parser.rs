//! Recursive-descent parser producing a small AST (`ast.rs`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::ast::{BinOp, Expr, ExprNode, Literal, UnaryOp};
use super::lexer::{Token, TokenKind, tokenize};
use orrery_base::{ErrorCode, OrreryError};

/// Node runs out of stack on deeply nested input and throws; Rust would abort the process. These
/// bounds sit where Node gives up (about 800 nested brackets, about 6,000 chained operators), and
/// reaching one is the same error.
pub(crate) const MAX_NESTING: u32 = 800;
pub(crate) const MAX_HEIGHT: u32 = 6_000;

/// Stack kept free for one level of recursion, and how much is added when it runs short.
const RED_ZONE: usize = 128 * 1024;
const STACK_STEP: usize = 2 * 1024 * 1024;

/// Run `f` with enough stack for one more level.
pub(crate) fn with_stack<T>(f: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(RED_ZONE, STACK_STEP, f)
}

/// What Node throws when the stack runs out.
pub(crate) fn stack_exceeded() -> OrreryError {
    OrreryError::plain("Maximum call stack size exceeded")
}

const WORD_OPS: [&str; 8] = [
    "in",
    "contains",
    "matches",
    "and",
    "or",
    "not",
    "startsWith",
    "endsWith",
];

const COMPARISONS: [(&str, BinOp); 11] = [
    ("==", BinOp::Eq),
    ("!=", BinOp::Ne),
    ("<=", BinOp::Le),
    (">=", BinOp::Ge),
    ("<", BinOp::Lt),
    (">", BinOp::Gt),
    ("in", BinOp::In),
    ("contains", BinOp::Contains),
    ("matches", BinOp::Matches),
    ("startsWith", BinOp::StartsWith),
    ("endsWith", BinOp::EndsWith),
];

struct Parser<'a> {
    toks: Vec<Token>,
    i: usize,
    src: &'a str,
    nesting: u32,
}

type Parsed = Result<Expr, OrreryError>;

fn expr(node: ExprNode) -> Parsed {
    let below = match &node {
        ExprNode::Lit(_) | ExprNode::Ident(_) => 0,
        ExprNode::Member { obj, .. } => obj.height,
        ExprNode::Index { obj, idx } => obj.height.max(idx.height),
        ExprNode::Call { args, .. } => args.iter().map(|a| a.height).max().unwrap_or(0),
        ExprNode::Unary { x, .. } => x.height,
        ExprNode::Bin { l, r, .. } => l.height.max(r.height),
        ExprNode::Cond { c, a, b } => c.height.max(a.height).max(b.height),
        ExprNode::List(items) => items.iter().map(|a| a.height).max().unwrap_or(0),
    };
    if below >= MAX_HEIGHT {
        return Err(stack_exceeded());
    }
    Ok(Expr {
        node,
        height: below + 1,
    })
}

fn bin(op: BinOp, l: Expr, r: Expr) -> Parsed {
    expr(ExprNode::Bin {
        op,
        l: Rc::new(l),
        r: Rc::new(r),
    })
}

impl Parser<'_> {
    fn parse(&mut self) -> Parsed {
        let e = self.ternary()?;
        if self.peek().is_none_or(|t| t.kind != TokenKind::Eof) {
            return Err(self.fail("unexpected trailing input"));
        }
        Ok(e)
    }

    fn peek(&self) -> Option<&Token> {
        self.toks.get(self.i)
    }

    fn next(&mut self) -> Option<Token> {
        let t = self.toks.get(self.i).cloned();
        self.i += 1;
        t
    }

    fn fail(&self, msg: &str) -> OrreryError {
        match self.peek() {
            Some(t) => OrreryError::new(
                ErrorCode::ExpressionSyntax,
                format!("{msg} at {} in \"{}\"", t.pos, self.src),
            ),
            // `a.` consumed the end marker, so there is no position left to name. The TypeScript
            // fails on reading it, and `orrery validate` shows that text.
            None => OrreryError::plain("Cannot read properties of undefined (reading 'pos')"),
        }
    }

    fn is_op(&self, v: &str) -> bool {
        match self.peek().map(|t| &t.kind) {
            Some(TokenKind::Op(op)) => *op == v,
            Some(TokenKind::Ident(word)) => &**word == v && WORD_OPS.contains(&v),
            _ => false,
        }
    }

    fn eat_op(&mut self, v: &str) -> bool {
        let hit = self.is_op(v);
        if hit {
            self.i += 1;
        }
        hit
    }

    fn expect_op(&mut self, v: &str) -> Result<(), OrreryError> {
        if self.eat_op(v) {
            Ok(())
        } else {
            Err(self.fail(&format!("expected '{v}'")))
        }
    }

    /// Every way back into the grammar from inside itself passes here or `not`/`unary`.
    fn nested(&mut self, f: impl FnOnce(&mut Self) -> Parsed) -> Parsed {
        if self.nesting >= MAX_NESTING {
            return Err(stack_exceeded());
        }
        self.nesting += 1;
        let out = with_stack(|| f(self));
        self.nesting -= 1;
        out
    }

    fn ternary(&mut self) -> Parsed {
        self.nested(|p| {
            let c = p.or()?;
            if !p.eat_op("?") {
                return Ok(c);
            }
            let a = p.ternary()?;
            p.expect_op(":")?;
            let b = p.ternary()?;
            expr(ExprNode::Cond {
                c: Rc::new(c),
                a: Rc::new(a),
                b: Rc::new(b),
            })
        })
    }

    fn or(&mut self) -> Parsed {
        let mut l = self.and()?;
        while self.eat_op("||") || self.eat_op("or") {
            l = bin(BinOp::Or, l, self.and()?)?;
        }
        Ok(l)
    }

    fn and(&mut self) -> Parsed {
        let mut l = self.not()?;
        while self.eat_op("&&") || self.eat_op("and") {
            l = bin(BinOp::And, l, self.not()?)?;
        }
        Ok(l)
    }

    fn not(&mut self) -> Parsed {
        if self.eat_op("!") || self.eat_op("not") {
            let x = self.nested(Self::not)?;
            return expr(ExprNode::Unary {
                op: UnaryOp::Not,
                x: Rc::new(x),
            });
        }
        self.cmp()
    }

    fn cmp(&mut self) -> Parsed {
        let l = self.add()?;
        for (text, op) in COMPARISONS {
            if self.eat_op(text) {
                return bin(op, l, self.add()?);
            }
        }
        Ok(l)
    }

    fn add(&mut self) -> Parsed {
        let mut l = self.mul()?;
        loop {
            let op = if self.eat_op("+") {
                BinOp::Add
            } else if self.eat_op("-") {
                BinOp::Sub
            } else {
                return Ok(l);
            };
            l = bin(op, l, self.mul()?)?;
        }
    }

    fn mul(&mut self) -> Parsed {
        let mut l = self.unary()?;
        loop {
            let op = if self.eat_op("*") {
                BinOp::Mul
            } else if self.eat_op("/") {
                BinOp::Div
            } else if self.eat_op("%") {
                BinOp::Rem
            } else {
                return Ok(l);
            };
            l = bin(op, l, self.unary()?)?;
        }
    }

    fn unary(&mut self) -> Parsed {
        if self.eat_op("-") {
            let x = self.nested(Self::unary)?;
            return expr(ExprNode::Unary {
                op: UnaryOp::Neg,
                x: Rc::new(x),
            });
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Parsed {
        let mut e = self.primary()?;
        loop {
            if self.eat_op(".") {
                let Some(Token {
                    kind: TokenKind::Ident(prop),
                    ..
                }) = self.next()
                else {
                    return Err(self.fail("expected property name"));
                };
                e = expr(ExprNode::Member { obj: Rc::new(e), prop })?;
            } else if self.eat_op("[") {
                let idx = self.ternary()?;
                self.expect_op("]")?;
                e = expr(ExprNode::Index {
                    obj: Rc::new(e),
                    idx: Rc::new(idx),
                })?;
            } else if let ExprNode::Ident(name) = &e.node
                && self.is_op("(")
            {
                let name = name.clone();
                self.i += 1;
                let args = self.items(")")?;
                e = expr(ExprNode::Call { name, args })?;
            } else {
                return Ok(e);
            }
        }
    }

    /// A comma-separated list up to and including `close`.
    fn items(&mut self, close: &str) -> Result<Vec<Expr>, OrreryError> {
        let mut items = Vec::new();
        if !self.is_op(close) {
            items.push(self.ternary()?);
            while self.eat_op(",") {
                items.push(self.ternary()?);
            }
        }
        self.expect_op(close)?;
        Ok(items)
    }

    fn primary(&mut self) -> Parsed {
        match self.next().map(|t| t.kind) {
            Some(TokenKind::Num(n)) => return expr(ExprNode::Lit(Literal::Number(n))),
            Some(TokenKind::Str(s)) => return expr(ExprNode::Lit(Literal::String(s))),
            Some(TokenKind::Ident(word)) => {
                return expr(match &*word {
                    "true" => ExprNode::Lit(Literal::Bool(true)),
                    "false" => ExprNode::Lit(Literal::Bool(false)),
                    "null" => ExprNode::Lit(Literal::Null),
                    _ => ExprNode::Ident(word),
                });
            }
            Some(TokenKind::Op("(")) => {
                let e = self.ternary()?;
                self.expect_op(")")?;
                return Ok(e);
            }
            Some(TokenKind::Op("[")) => {
                let items = self.items("]")?;
                return expr(ExprNode::List(items));
            }
            _ => {}
        }
        self.i -= 1;
        Err(self.fail("unexpected token"))
    }
}

const CACHE_SIZE: usize = 5_000;

thread_local! {
    static CACHE: RefCell<HashMap<String, Rc<Expr>>> = RefCell::new(HashMap::new());
}

pub fn parse_expression(src: &str) -> Result<Rc<Expr>, OrreryError> {
    if let Some(hit) = CACHE.with_borrow(|cache| cache.get(src).cloned()) {
        return Ok(hit);
    }
    let mut parser = Parser {
        toks: tokenize(src)?,
        i: 0,
        src,
        nesting: 0,
    };
    let ast = Rc::new(parser.parse()?);
    CACHE.with_borrow_mut(|cache| {
        if cache.len() > CACHE_SIZE {
            cache.clear();
        }
        cache.insert(src.to_owned(), ast.clone());
    });
    Ok(ast)
}
