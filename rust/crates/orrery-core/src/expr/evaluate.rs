//! Evaluator for the expression language. Sandboxed: no prototype access, no assignment, no
//! user-defined functions; only the whitelisted built-ins below.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_js::regexp::RegExp;

use super::ast::{BinOp, Expr, ExprNode, UnaryOp};
use super::coerce::coerce_workflow_string;
use super::parser::parse_expression;
use super::value::{JsValue, OBJECT_METHODS, inherits, js_error};
use orrery_base::{ErrorCode, OrreryError};

pub type ExprFunction = Rc<dyn Fn(&[JsValue]) -> Result<JsValue, OrreryError>>;

/// The names of the built-in functions.
pub const BUILTIN_FUNCTIONS: [&str; 23] = [
    "len", "exists", "empty", "default", "str", "num", "bool", "lower", "upper", "trim", "json", "keys", "values",
    "first", "last", "join", "count", "pluck", "all", "any", "min", "max", "range",
];

type Evaluated = Result<JsValue, OrreryError>;

/// The largest array JavaScript makes.
const MAX_ARRAY_LENGTH: f64 = 4_294_967_295.0;

fn builtin(name: &str, args: &[JsValue]) -> Option<Evaluated> {
    let arg = |i: usize| args.get(i).unwrap_or(&JsValue::Undefined);
    let x = arg(0);
    let text = |v: &JsValue| {
        if v.is_nullish() {
            "".into()
        } else {
            coerce_workflow_string(v)
        }
    };
    let count = |n: usize| JsValue::Number(n as f64);
    Some(Ok(match name {
        "len" => match x {
            JsValue::Array(items) => count(items.len()),
            JsValue::String(s) => count(orrery_js::string::len(s)),
            JsValue::Object(entries) => count(entries.len()),
            JsValue::Host(object) => count(object.keys().len()),
            _ => count(0),
        },
        "exists" => JsValue::Bool(!x.is_nullish()),
        "empty" => JsValue::Bool(match x {
            JsValue::Undefined | JsValue::Null => true,
            JsValue::String(s) => s.is_empty(),
            JsValue::Array(items) => items.is_empty(),
            JsValue::Object(entries) => entries.is_empty(),
            JsValue::Host(object) => object.keys().is_empty(),
            JsValue::Bool(_) | JsValue::Number(_) | JsValue::Method(_) => false,
        }),
        "default" => {
            if x.is_nullish() || x.as_str() == Some("") {
                arg(1).clone()
            } else {
                x.clone()
            }
        }
        "str" => match x {
            JsValue::Undefined | JsValue::Null => "".into(),
            JsValue::String(_) => x.clone(),
            _ => x.json_text().into(),
        },
        "num" => JsValue::Number(x.to_number()),
        "bool" => JsValue::Bool(truthy(x)),
        "lower" => text(x).to_lowercase().into(),
        "upper" => text(x).to_uppercase().into(),
        "trim" => orrery_js::string::trim(&text(x)).into(),
        "json" => x.json_text().into(),
        "keys" => match x {
            JsValue::Host(object) => JsValue::array(object.keys().into_iter().map(JsValue::String)),
            _ => JsValue::array(x.entries().into_iter().map(|(k, _)| JsValue::String(k))),
        },
        "values" => JsValue::array(x.entries().into_iter().map(|(_, v)| v)),
        "first" => x.as_array().and_then(<[_]>::first).cloned().unwrap_or_default(),
        "last" => x.as_array().and_then(<[_]>::last).cloned().unwrap_or_default(),
        "join" => match x {
            JsValue::Array(items) => {
                let sep = if arg(1).is_nullish() {
                    ",".into()
                } else {
                    coerce_workflow_string(arg(1))
                };
                let parts: Vec<Rc<str>> = items.iter().map(JsValue::to_js_string).collect();
                parts.join(&*sep).into()
            }
            _ => "".into(),
        },
        "count" => match (x, arg(1)) {
            (JsValue::Array(items), JsValue::Undefined) => count(items.len()),
            (JsValue::Array(items), wanted) => count(items.iter().filter(|v| v.strict_eq(wanted)).count()),
            _ => count(0),
        },
        "pluck" => JsValue::array(x.as_array().unwrap_or_default().iter().map(|v| match v {
            JsValue::Array(_) | JsValue::Object(_) | JsValue::Host(_) => v.property(&arg(1).to_js_string()),
            _ => JsValue::Undefined,
        })),
        "all" => JsValue::Bool(x.as_array().is_some_and(|items| items.iter().all(truthy))),
        "any" => JsValue::Bool(x.as_array().is_some_and(|items| items.iter().any(truthy))),
        "min" => JsValue::Number(extreme(args, f64::INFINITY, |a, b| {
            if b < a || (a == b && b.is_sign_negative()) {
                b
            } else {
                a
            }
        })),
        "max" => JsValue::Number(extreme(args, f64::NEG_INFINITY, |a, b| {
            if b > a || (a == b && b.is_sign_positive()) {
                b
            } else {
                a
            }
        })),
        "range" => return Some(range(x.to_number())),
        // What JavaScript finds on every object, and so in the table of functions.
        "toString" => "[object Undefined]".into(),
        "constructor" => x.clone(),
        "__proto__" => return Some(Err(js_error("fn is not a function"))),
        _ if OBJECT_METHODS.contains(&name) => {
            return Some(Err(js_error("Cannot convert undefined or null to object")));
        }
        _ => return None,
    }))
}

/// `range(n)`: the whole numbers from 0 that are below `n`.
pub(crate) fn range(n: f64) -> Evaluated {
    // `Math.max(0, NaN)` is NaN, which as a length is 0.
    let length = if n.is_nan() { 0.0 } else { n.max(0.0).trunc() };
    if length > MAX_ARRAY_LENGTH {
        return Err(js_error("Invalid array length"));
    }
    Ok(JsValue::array((0..length as u64).map(|i| JsValue::Number(i as f64))))
}

/// `Math.min`/`Math.max` over the arguments, arrays among them opened once. `pick` takes the one to
/// keep of two numbers, and has to order -0 before 0 as JavaScript does.
fn extreme(args: &[JsValue], empty: f64, pick: fn(f64, f64) -> f64) -> f64 {
    let mut out = empty;
    let mut nan = false;
    let mut take = |v: &JsValue| {
        let n = v.to_number();
        nan |= n.is_nan();
        out = pick(out, n);
    };
    for arg in args {
        match arg {
            JsValue::Array(items) => items.iter().for_each(&mut take),
            _ => take(arg),
        }
    }
    if nan { f64::NAN } else { out }
}

pub fn truthy(v: &JsValue) -> bool {
    v.truthy()
}

/// Whether a pattern, the second, matches in a text.
pub type MatchesFunction = Rc<dyn Fn(&str, &str) -> Result<bool, OrreryError>>;

#[derive(Clone, Default)]
pub struct EvalOptions {
    /// Functions beside the built-ins, which they replace when they share a name.
    pub functions: HashMap<String, ExprFunction>,
    /// Answers the `matches` operator in place of a regular expression tried here.
    pub matches: Option<MatchesFunction>,
    /// Told of each function call that is really made, before its arguments are read.
    pub on_call: Option<Rc<dyn Fn(&str, &[Expr])>>,
}

pub fn evaluate_expression(src: &str, context: &JsValue, options: &EvalOptions) -> Result<JsValue, OrreryError> {
    let ast = parse_expression(src)?;
    evaluate_ast(&ast, context, options)
}

/// [`evaluate_expression`] for an expression, or a part of one, that is already parsed.
pub fn evaluate_ast(e: &Expr, context: &JsValue, options: &EvalOptions) -> Result<JsValue, OrreryError> {
    eval(e, context, options)
}

pub fn evaluate_condition(src: &str, context: &JsValue, options: &EvalOptions) -> Result<bool, OrreryError> {
    Ok(truthy(&evaluate_expression(src, context, options)?))
}

/// Read `obj[key]`. The three names that reach a prototype are never read.
fn get(obj: &JsValue, key: &str) -> JsValue {
    if matches!(key, "__proto__" | "constructor" | "prototype") {
        JsValue::Undefined
    } else {
        obj.property(key)
    }
}

/// What is left to do with the value of a chain's left end.
enum Link<'a> {
    Property(Rc<str>),
    Operator(BinOp, &'a Expr),
}

/// A chain of operators or properties can be thousands long, so it is followed to its left end and
/// worked out from there, without recursion.
fn eval(e: &Expr, ctx: &JsValue, options: &EvalOptions) -> Evaluated {
    let mut links = Vec::new();
    let mut left = e;
    loop {
        left = match &left.node {
            ExprNode::Member { obj, prop } => {
                links.push(Link::Property(prop.clone()));
                obj
            }
            // The key is worked out before the object it is looked up in.
            ExprNode::Index { obj, idx } => {
                links.push(Link::Property(eval(idx, ctx, options)?.to_js_string()));
                obj
            }
            ExprNode::Bin { op, l, r } => {
                links.push(Link::Operator(*op, r));
                l
            }
            _ => break,
        };
    }
    let mut value = eval_end(left, ctx, options)?;
    while let Some(link) = links.pop() {
        value = match link {
            Link::Property(key) => get(&value, &key),
            Link::Operator(BinOp::And, right) => {
                if truthy(&value) {
                    eval(right, ctx, options)?
                } else {
                    JsValue::Bool(false)
                }
            }
            Link::Operator(BinOp::Or, right) => {
                if truthy(&value) {
                    value
                } else {
                    eval(right, ctx, options)?
                }
            }
            Link::Operator(op, right) => binary(op, &value, &eval(right, ctx, options)?, options)?,
        };
    }
    Ok(value)
}

fn eval_end(e: &Expr, ctx: &JsValue, options: &EvalOptions) -> Evaluated {
    Ok(match &e.node {
        ExprNode::Lit(v) => v.to_value(),
        ExprNode::Ident(name) => get(ctx, name),
        ExprNode::List(items) => JsValue::array(
            items
                .iter()
                .map(|x| eval(x, ctx, options))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        ExprNode::Call { name, args } => {
            let custom = options.functions.get(&**name);
            // The function is looked up before its arguments are evaluated.
            if custom.is_none() && builtin(name, &[]).is_none() {
                return Err(OrreryError::new(
                    ErrorCode::ExpressionEval,
                    format!("unknown function {name}()"),
                ));
            }
            if let Some(on_call) = &options.on_call {
                on_call(name, args);
            }
            let args = args
                .iter()
                .map(|a| eval(a, ctx, options))
                .collect::<Result<Vec<_>, _>>()?;
            match custom {
                Some(f) => f(&args)?,
                None => builtin(name, &args).unwrap_or(Ok(JsValue::Undefined))?,
            }
        }
        ExprNode::Unary { op, x } => {
            let x = eval(x, ctx, options)?;
            match op {
                UnaryOp::Not => JsValue::Bool(!truthy(&x)),
                UnaryOp::Neg => JsValue::Number(-x.to_number()),
            }
        }
        ExprNode::Cond { c, a, b } => {
            if truthy(&eval(c, ctx, options)?) {
                eval(a, ctx, options)?
            } else {
                eval(b, ctx, options)?
            }
        }
        // Links of a chain, which `eval` has followed already.
        ExprNode::Member { .. } | ExprNode::Index { .. } | ExprNode::Bin { .. } => eval(e, ctx, options)?,
    })
}

fn binary(op: BinOp, l: &JsValue, r: &JsValue, options: &EvalOptions) -> Evaluated {
    let text = |v: &JsValue| {
        if v.is_nullish() {
            "".into()
        } else {
            coerce_workflow_string(v)
        }
    };
    let number = |f: fn(f64, f64) -> f64| JsValue::Number(f(l.to_number(), r.to_number()));
    let ordered = |f: fn(Ordering) -> bool| JsValue::Bool(l.compare(r).is_some_and(f));
    Ok(match op {
        BinOp::Eq => JsValue::Bool(loose_eq(l, r)),
        BinOp::Ne => JsValue::Bool(!loose_eq(l, r)),
        BinOp::Lt => ordered(Ordering::is_lt),
        BinOp::Le => ordered(Ordering::is_le),
        BinOp::Gt => ordered(Ordering::is_gt),
        BinOp::Ge => ordered(Ordering::is_ge),
        BinOp::Add => {
            if l.as_str().is_some() || r.as_str().is_some() {
                format!("{}{}", text(l), text(r)).into()
            } else {
                number(|a, b| a + b)
            }
        }
        BinOp::Sub => number(|a, b| a - b),
        BinOp::Mul => number(|a, b| a * b),
        BinOp::Div => number(|a, b| a / b),
        BinOp::Rem => number(|a, b| a % b),
        BinOp::In => JsValue::Bool(match r {
            JsValue::Array(items) => items.iter().any(|x| loose_eq(x, l)),
            JsValue::String(s) => s.contains(&*l.to_js_string()),
            // `in` sees what an object inherits too.
            JsValue::Object(entries) => {
                let key = l.to_js_string();
                entries.contains_key(&*key) || inherits(&key)
            }
            JsValue::Host(object) => object.has(&l.to_js_string()),
            JsValue::Undefined | JsValue::Null | JsValue::Bool(_) | JsValue::Number(_) | JsValue::Method(_) => false,
        }),
        BinOp::Contains => JsValue::Bool(match l {
            JsValue::Array(items) => items.iter().any(|x| loose_eq(x, r)),
            JsValue::String(s) => s.contains(&*r.to_js_string()),
            _ => false,
        }),
        BinOp::Matches => {
            let (text, pattern) = (text(l), r.to_js_string());
            JsValue::Bool(match &options.matches {
                Some(matches) => matches(&text, &pattern)?,
                None => RegExp::new(&pattern, "").map_err(OrreryError::foreign)?.test(&text),
            })
        }
        BinOp::StartsWith => JsValue::Bool(text(l).starts_with(&*r.to_js_string())),
        BinOp::EndsWith => JsValue::Bool(text(l).ends_with(&*r.to_js_string())),
        // Short-circuiting operators never get here.
        BinOp::And | BinOp::Or => JsValue::Undefined,
    })
}

fn loose_eq(a: &JsValue, b: &JsValue) -> bool {
    if a.strict_eq(b) {
        return true;
    }
    match (a, b) {
        _ if a.is_nullish() => b.is_nullish(),
        (JsValue::Number(a), JsValue::String(_)) => *a == b.to_number(),
        (JsValue::String(_), JsValue::Number(b)) => a.to_number() == *b,
        (JsValue::Bool(_), _) | (_, JsValue::Bool(_)) => truthy(a) == truthy(b),
        _ => false,
    }
}

/// Syntax-check without evaluating. Returns an error message, or `None` when it parses.
pub fn check_expression(src: &str) -> Option<String> {
    parse_expression(src).err().map(|e| e.message().to_owned())
}
