//! Text to a concrete syntax tree.

pub(crate) mod cst;
mod lexer;
mod parser;

pub(crate) use parser::parse_cst;
