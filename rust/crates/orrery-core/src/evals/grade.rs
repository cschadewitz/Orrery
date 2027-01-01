//! The built-in graders (#2467): checks that need no model, cost nothing and give the same answer
//! every time. The judge (#2468) is separate.
//!
//! What cannot be read is never a pass:
//!
//! | What | Grade |
//! | --- | --- |
//! | The run did not make the artifact, or the artifact has no such field | `fail` |
//! | The artifact exists but its body cannot be read | `ungraded` |
//! | The run's outcome, turns, duration or all of its cost was not recorded | `ungraded` |
//! | A pattern cannot be used, or the grader's patterns together need too much time or text | `ungraded` |
//! | An expression failed, or was true after reading an artifact the run did not make | `ungraded` |
//!
//! The last row does not apply to an artifact the expression tested with `exists`, `empty`, `default`
//! or `in`: its author has said what absence means. A test that was skipped (`true || exists(...)`)
//! says nothing. A missing field reads as empty in an
//! expression, as it does in a workflow. A grader with several conditions fails when any of them
//! does, whatever the others could not tell.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, OrreryError, Result, caught};
use orrery_js::json::{Value, to_value};
use orrery_js::{number, string};
use orrery_model::model_evals::TextList;
use orrery_model::{
    Artifact, EVAL_LIMITS, EvalCase, EvalGrade, EvalGradeVerdict, EvalGrader, EvalTrialOutcome, EvalUsage,
    ExpressionGrader, FieldGrader, OutcomeGrader, RunState, TextGrader, UsageGrader,
};

use super::artifacts::{EvalNamed, find_eval_artifact, made_before, newest_eval_artifacts};
use super::line::one_line;
use super::pattern::{EVAL_PATTERN_LIMITS, EvalPatternLimits, EvalPatternProgram, PatternProblem, PatternTester};
use crate::events::latest_step_for_node;
use crate::expr::ast::{Expr, ExprNode};
use crate::expr::evaluate::range;
use crate::expr::{EvalOptions, HostObject, JsObject, JsValue, evaluate_condition, inherited, inherits};
use crate::util::path_get::artifact_field_get;

/// An artifact with its body. No `content` means the body could not be read.
#[derive(Clone, Debug, PartialEq)]
pub struct EvalArtifact {
    pub artifact: Artifact,
    pub content: Option<String>,
}

impl EvalNamed for EvalArtifact {
    fn name(&self) -> &str {
        self.artifact.name()
    }
    fn kind(&self) -> &str {
        self.artifact.kind()
    }
    fn version(&self) -> i64 {
        self.artifact.version()
    }
    fn created_at(&self) -> &str {
        self.artifact.created_at()
    }
}

/// A finished trial, as the graders read it.
#[derive(Clone, Copy)]
pub struct GradableTrial<'a> {
    pub case: &'a EvalCase,
    pub state: &'a RunState,
    /// How the run ended, as the journal records it for the trial, so a grade and the record agree.
    pub outcome: Option<EvalTrialOutcome>,
    /// Every artifact the finished run can see, its child runs' included. Older versions may be among them.
    pub artifacts: &'a [EvalArtifact],
    pub duration_ms: Option<i64>,
    pub usage: Option<&'a EvalUsage>,
    /// `text` without the run's protected values. Everything a grade says goes through it.
    pub redact: &'a dyn Fn(&str) -> String,
}

/// What the built-in checks work with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalCheckOptions {
    /// What tries the patterns, which is [`EvalPatternProgram::own`] in the daemon. Without one, a check
    /// that needs a pattern cannot tell.
    pub program: Option<EvalPatternProgram>,
    pub patterns: EvalPatternLimits,
}

impl EvalCheckOptions {
    pub fn new(program: Option<EvalPatternProgram>) -> Self {
        EvalCheckOptions {
            program,
            patterns: EVAL_PATTERN_LIMITS,
        }
    }
}

struct Finding {
    verdict: EvalGradeVerdict,
    reason: String,
}

fn finding(verdict: EvalGradeVerdict, reason: impl Into<String>) -> Finding {
    let reason = reason.into();
    Finding { verdict, reason }
}
fn pass(reason: impl Into<String>) -> Finding {
    finding(EvalGradeVerdict::Pass, reason)
}
fn fail(reason: impl Into<String>) -> Finding {
    finding(EvalGradeVerdict::Fail, reason)
}
fn ungraded(reason: impl Into<String>) -> Finding {
    finding(EvalGradeVerdict::Ungraded, reason)
}

/// Any failure decides; then anything that could not be told; only then is it a pass.
fn together(findings: &[Finding]) -> Finding {
    let has = |verdict: &EvalGradeVerdict| findings.iter().any(|f| f.verdict == *verdict);
    let decisive = [EvalGradeVerdict::Fail, EvalGradeVerdict::Ungraded];
    let verdict = decisive.into_iter().find(has).unwrap_or(EvalGradeVerdict::Pass);
    let of_it = findings.iter().filter(|f| f.verdict == verdict);
    let reasons: Vec<&str> = of_it.map(|f| f.reason.as_str()).collect();
    finding(verdict, reasons.join("; "))
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    text.chars().take(max - 1).chain(['…']).collect()
}

/// The longest piece of a value that is quoted in a reason.
const QUOTED: usize = 80;

impl GradableTrial<'_> {
    /// A value as a reason shows it. Redacted whole, before it is cut: half a protected value is still one.
    fn quote(&self, value: &JsValue) -> String {
        let shown = match value {
            JsValue::Array(_) => return "a list".to_owned(),
            JsValue::Object(_) | JsValue::Host(_) => return "an object".to_owned(),
            _ => cut(&(self.redact)(&value.to_js_string()), QUOTED),
        };
        match value {
            JsValue::String(_) => format!("\"{shown}\""),
            _ => shown,
        }
    }

    /// One line within the limit, with nothing protected in it.
    fn line(&self, reason: &str) -> String {
        let max = EVAL_LIMITS.reason_chars as usize;
        let line = one_line(&(self.redact)(reason));
        // The limit counts UTF-16 units, and `cut` counts whole characters.
        let mut kept = cut(&line, max);
        while string::len(&kept) > max {
            kept = cut(&kept, kept.chars().count() - 1);
        }
        if kept.is_empty() {
            "no reason was given".to_owned()
        } else {
            kept
        }
    }
}

/// Grade with every built-in check, in order. A `judge` among `graders` is left out: it is not one.
pub async fn grade_with_built_in_checks(
    graders: &[EvalGrader],
    trial: &GradableTrial<'_>,
    options: &EvalCheckOptions,
) -> Vec<EvalGrade> {
    let mut patterns = PatternTester::new(options.program.clone(), options.patterns);
    let mut grades = Vec::new();
    for grader in graders {
        let id = match grader {
            EvalGrader::Outcome(grader) => &grader.id,
            EvalGrader::Field(grader) => &grader.id,
            EvalGrader::Text(grader) => &grader.id,
            EvalGrader::Expression(grader) => &grader.id,
            EvalGrader::Usage(grader) => &grader.id,
            EvalGrader::Judge(_) => continue,
        };
        patterns.next_grader();
        let checked = caught(async {
            let Finding { verdict, reason } = check(grader, trial, &mut patterns).await?;
            Ok(EvalGrade::new(id.clone(), verdict, trial.line(&reason)))
        });
        // The error may quote what the run made, so it is not repeated.
        grades.push(checked.await.unwrap_or_else(|_| {
            let reason = "the check itself failed".to_owned();
            EvalGrade::new(id.clone(), EvalGradeVerdict::Ungraded, reason)
        }));
    }
    patterns.close().await;
    grades
}

async fn check(grader: &EvalGrader, trial: &GradableTrial<'_>, patterns: &mut PatternTester) -> Result<Finding> {
    Ok(match grader {
        EvalGrader::Outcome(grader) => check_outcome(grader, trial),
        EvalGrader::Field(grader) => check_field(grader, trial),
        EvalGrader::Text(grader) => check_text(grader, trial, patterns).await,
        EvalGrader::Expression(grader) => check_expression(grader, trial, patterns).await,
        EvalGrader::Usage(grader) => check_usage(grader, trial),
        EvalGrader::Judge(_) => return Err(OrreryError::plain("a judge is not a built-in check")),
    })
}

fn check_outcome(grader: &OutcomeGrader, trial: &GradableTrial<'_>) -> Finding {
    let Some(outcome) = trial.outcome else {
        return ungraded("the run has no recorded outcome");
    };
    if outcome.as_str() == grader.expect.as_str() {
        pass(format!("the run ended in {outcome}"))
    } else {
        fail(format!("the run ended in {outcome}, not {}", grader.expect))
    }
}

fn not_made(name: &str) -> Finding {
    fail(format!("the run made no artifact called \"{name}\""))
}

/// Equal as a decision compares a field with its options: as text, so front matter's `3` is `"3"`.
fn same(value: &JsValue, wanted: &JsValue) -> bool {
    value.strict_eq(wanted)
        || (!value.is_nullish()
            && !wanted.is_nullish()
            && value.type_of() != "object"
            && value.to_js_string() == wanted.to_js_string())
}

fn as_number(value: &JsValue) -> Option<f64> {
    let n = match value {
        JsValue::String(text) if !string::trim(text).is_empty() => number::from_string(text),
        JsValue::Number(n) => *n,
        _ => return None,
    };
    n.is_finite().then_some(n)
}

fn check_field(grader: &FieldGrader, trial: &GradableTrial<'_>) -> Finding {
    let Some(found) = find_eval_artifact(trial.artifacts, &grader.artifact) else {
        return not_made(&grader.artifact);
    };
    let data = Value::Object(found.artifact.data.clone().into_iter().collect());
    let Some(value) = artifact_field_get(&data, &grader.field).map(JsValue::from) else {
        return fail(format!("\"{}\" has no field \"{}\"", grader.artifact, grader.field));
    };
    let is = format!("{} is {}", grader.field, trial.quote(&value));

    if let Some(wanted) = &grader.equals {
        let wanted = JsValue::from(to_value(wanted));
        return if same(&value, &wanted) {
            pass(is)
        } else {
            fail(format!("{is}, not {}", trial.quote(&wanted)))
        };
    }
    if let Some(one_of) = &grader.one_of {
        let one_of: Vec<JsValue> = one_of.iter().map(|wanted| JsValue::from(to_value(wanted))).collect();
        return if one_of.iter().any(|wanted| same(&value, wanted)) {
            pass(is)
        } else {
            let listed: Vec<String> = one_of.iter().map(|wanted| trial.quote(wanted)).collect();
            fail(format!("{is}, not one of {}", listed.join(", ")))
        };
    }
    let Some(n) = as_number(&value) else {
        return fail(format!("{is}, which is not a number"));
    };
    if let Some(min) = grader.min.filter(|min| n < *min) {
        return fail(format!("{is}, below {}", number::to_string(min)));
    }
    if let Some(max) = grader.max.filter(|max| n > *max) {
        return fail(format!("{is}, above {}", number::to_string(max)));
    }
    pass(is)
}

fn pattern_problem(problem: PatternProblem) -> Finding {
    ungraded(match problem {
        PatternProblem::TimedOut => "matching patterns took too long",
        PatternProblem::TooMuch => "it needs more pattern matching than one check may do",
        PatternProblem::Invalid => "a pattern is not a regular expression",
        PatternProblem::Failed => "a pattern could not be tried",
    })
}

async fn check_text(grader: &TextGrader, trial: &GradableTrial<'_>, patterns: &mut PatternTester) -> Finding {
    let Some(found) = find_eval_artifact(trial.artifacts, &grader.artifact) else {
        return not_made(&grader.artifact);
    };
    let Some(content) = &found.content else {
        return ungraded(format!("the text of \"{}\" could not be read", grader.artifact));
    };

    let fold = |text: &str| {
        if grader.ignore_case {
            text.to_lowercase()
        } else {
            text.to_owned()
        }
    };
    let text = fold(content);
    fn list(wanted: &Option<TextList>) -> &[String] {
        match wanted {
            None => &[],
            Some(TextList::String(one)) => std::slice::from_ref(one),
            Some(TextList::List(all)) => all,
        }
    }
    let say = |text: &str| trial.quote(&JsValue::string(text));
    let mut findings: Vec<Finding> = Vec::new();
    for wanted in list(&grader.contains) {
        findings.push(if text.contains(&fold(wanted)) {
            pass(format!("it contains {}", say(wanted)))
        } else {
            fail(format!("it does not contain {}", say(wanted)))
        });
    }
    for unwanted in list(&grader.not_contains) {
        findings.push(if text.contains(&fold(unwanted)) {
            fail(format!("it contains {}", say(unwanted)))
        } else {
            pass(format!("it does not contain {}", say(unwanted)))
        });
    }
    // Nothing a pattern could say would change a fail, so it is not tried.
    if let Some(pattern) = &grader.matches
        && !findings.iter().any(|f| f.verdict == EvalGradeVerdict::Fail)
    {
        findings.push(match patterns.test(pattern, content, grader.ignore_case).await {
            Ok(true) => pass("it matches the pattern"),
            Ok(false) => fail("it does not match the pattern"),
            Err(problem) => pattern_problem(problem),
        });
    }
    together(&findings)
}

fn check_usage(grader: &UsageGrader, trial: &GradableTrial<'_>) -> Finding {
    let mut findings = Vec::new();
    let mut limit = |what: &str, used: Option<i64>, max: Option<i64>, unit: &str| {
        let Some(max) = max else { return };
        findings.push(match used {
            None => ungraded(format!("{what} was not recorded")),
            Some(used) if used <= max => pass(format!("{what} was {used}{unit}")),
            Some(used) => fail(format!("{what} was {used}{unit}, over {max}{unit}")),
        });
    };
    let turns = trial.usage.and_then(|usage| usage.turns);
    limit("the number of turns", turns, grader.max_turns, "");
    limit("the time taken", trial.duration_ms, grader.max_duration_ms, " ms");
    if let Some(max) = grader.max_cost_usd {
        findings.push(check_cost(max, trial.usage));
    }
    together(&findings)
}

fn check_cost(max: f64, usage: Option<&EvalUsage>) -> Finding {
    let is_usd = |currency: &str| currency.to_uppercase() == "USD";
    let costs = usage.map(|usage| usage.costs.as_slice()).unwrap_or_default();
    let spent = || costs.iter().filter(|cost| cost.amount > 0.0);
    let in_usd = spent().filter(|cost| is_usd(&cost.currency));
    let usd = in_usd.fold(0.0, |sum, cost| sum + cost.amount);
    let amount = number::to_string(number::from_string(&number::to_fixed(usd, 6)));
    // More than the limit is more than the limit, whatever else went unreported.
    if usd > max {
        let max = number::to_string(max);
        return fail(format!("the reported cost was ${amount}, over ${max}"));
    }
    let reported = usage.is_some_and(|usage| usage.cost_complete && !(costs.is_empty() && usage.turns != Some(0)));
    if !reported {
        return ungraded("not every agent reported its cost");
    }
    if spent().any(|cost| !is_usd(&cost.currency)) {
        return ungraded("some of the cost is not in US dollars");
    }
    pass(format!("the reported cost was ${amount}"))
}

// -------------------------------------------------------------- expression

/// Longest list `range()` makes here: the number may come from what an agent wrote.
const RANGE_LIMIT: u32 = 100_000;

const ARTIFACT_ROOTS: [&str; 2] = ["artifacts", "artifactsByKind"];

/// The functions whose first argument may be absent: calling one on an artifact asks whether it is there.
const ABSENCE_CHECKS: [&str; 3] = ["exists", "empty", "default"];

/// The artifact that `artifacts.x`, `artifacts['x']` or anything read from it names, as a key.
fn artifact_key(mut e: &Expr) -> Option<String> {
    loop {
        let (ExprNode::Member { obj, .. } | ExprNode::Index { obj, .. }) = &e.node else {
            return None;
        };
        if let ExprNode::Ident(root) = &obj.node
            && ARTIFACT_ROOTS.contains(&&**root)
        {
            return match &e.node {
                ExprNode::Member { prop, .. } => Some(format!("{root}.{prop}")),
                ExprNode::Index { idx, .. } => match &idx.node {
                    ExprNode::Lit(key) => Some(format!("{root}.{}", key.to_value().to_js_string())),
                    _ => None,
                },
                _ => None,
            };
        }
        e = obj;
    }
}

/// What JavaScript would have thrown while an expression read something.
#[derive(Clone, Copy)]
enum Fault {
    BodyUnreadable,
    /// `TypeError: Cannot convert object to primitive value`.
    NoText,
}

/// What one evaluation learned.
#[derive(Default)]
struct Learned {
    /// Artifacts that were read, though the run did not make them.
    read: RefCell<IndexSet<String>>,
    /// Artifacts asked after by a check that ran, so the author has said what their absence means.
    asked: RefCell<IndexSet<String>>,
    /// The first fault. Whatever the evaluation came to after it does not count.
    fault: Cell<Option<Fault>>,
    /// The pattern and the text an evaluation stopped at, for only another process may try it.
    wanted: RefCell<Option<(String, String)>>,
    /// How many patterns were asked for.
    patterns: Cell<usize>,
}

impl Learned {
    fn forget(&self) {
        self.read.borrow_mut().clear();
        self.asked.borrow_mut().clear();
        self.patterns.set(0);
    }

    fn fault(&self, fault: Fault) {
        self.fault.set(self.fault.get().or(Some(fault)));
    }
}

/// `artifacts` or `artifactsByKind`, which notices what is read of it and has no prototype.
struct Watched {
    root: &'static str,
    held: IndexMap<Rc<str>, JsValue>,
    learned: Rc<Learned>,
}

impl HostObject for Watched {
    fn keys(&self) -> Vec<Rc<str>> {
        self.held.keys().cloned().collect()
    }

    fn get(&self, key: &str) -> JsValue {
        self.held.get(key).cloned().unwrap_or_else(|| {
            let key = format!("{}.{key}", self.root);
            self.learned.read.borrow_mut().insert(key);
            JsValue::Undefined
        })
    }

    /// `'x' in artifacts`
    fn has(&self, key: &str) -> bool {
        let asked = format!("{}.{key}", self.root);
        self.learned.asked.borrow_mut().insert(asked);
        self.held.contains_key(key)
    }

    fn text(&self) -> Rc<str> {
        self.learned.fault(Fault::NoText);
        "".into()
    }
}

/// An artifact whose body could not be read, which is told only to an expression that reads it.
struct Unreadable {
    /// Its other fields.
    fields: JsObject,
    learned: Rc<Learned>,
}

const CONTENT: &str = "content";

impl HostObject for Unreadable {
    fn keys(&self) -> Vec<Rc<str>> {
        self.fields.keys().cloned().chain([CONTENT.into()]).collect()
    }

    fn get(&self, key: &str) -> JsValue {
        if key == CONTENT {
            self.learned.fault(Fault::BodyUnreadable);
            return JsValue::Undefined;
        }
        self.fields.get(key).cloned().unwrap_or_else(|| inherited(key))
    }

    fn has(&self, key: &str) -> bool {
        key == CONTENT || self.fields.contains_key(key) || inherits(key)
    }

    fn text(&self) -> Rc<str> {
        "[object Object]".into()
    }
}

fn expression_context(trial: &GradableTrial<'_>, learned: &Rc<Learned>) -> JsValue {
    let view = |a: &EvalArtifact| {
        let JsValue::Object(fields) = JsValue::from(to_value(&a.artifact)) else {
            return JsValue::Undefined;
        };
        let mut fields = Rc::unwrap_or_clone(fields);
        match &a.content {
            Some(content) => {
                fields.insert(CONTENT.into(), content.as_str().into());
                JsValue::Object(Rc::new(fields))
            }
            None => JsValue::Host(Rc::new(Unreadable {
                fields,
                learned: learned.clone(),
            })),
        }
    };
    let watched = |root: &'static str, held: IndexMap<Rc<str>, JsValue>| {
        let learned = learned.clone();
        (root, JsValue::Host(Rc::new(Watched { root, held, learned })))
    };
    let mut by_name = IndexMap::new();
    let mut by_kind: IndexMap<&str, (&EvalArtifact, JsValue)> = IndexMap::new();
    for (name, a) in newest_eval_artifacts(trial.artifacts) {
        let shown = view(a);
        by_name.insert(name.into(), shown.clone());
        if by_kind.get(a.kind()).is_none_or(|(held, _)| made_before(*held, a)) {
            by_kind.insert(a.kind(), (a, shown));
        }
    }
    let by_kind = by_kind.into_iter().map(|(kind, (_, shown))| (kind.into(), shown));
    let nodes: IndexSet<&str> = trial.state.steps.values().map(|step| step.node_id.as_str()).collect();
    let steps = nodes.into_iter().map(|id| {
        let latest = latest_step_for_node(trial.state, id);
        (id, JsValue::from(latest.map(to_value)))
    });
    let run = JsValue::from(to_value(&trial.state.run));
    JsValue::object([
        ("vars", run.property("vars")),
        ("run", run),
        watched("artifacts", by_name),
        watched("artifactsByKind", by_kind.collect()),
        ("steps", JsValue::object(steps)),
        (
            "case",
            JsValue::object([
                ("id", trial.case.id.as_str().into()),
                ("vars", to_value(&trial.case.vars).into()),
                ("expected", trial.case.expected.clone().into()),
            ]),
        ),
    ])
}

async fn check_expression(
    grader: &ExpressionGrader,
    trial: &GradableTrial<'_>,
    patterns: &mut PatternTester,
) -> Finding {
    let learned = Rc::new(Learned::default());
    let context = expression_context(trial, &learned);
    // Evaluating changes nothing, so an evaluation that needs a pattern stops, and starts again with
    // the answer. The same expression asks the same questions in the same order, so the answers are a
    // list, and no text is kept. `patterns` bounds how many rounds there are and how long they take.
    let answers: Rc<RefCell<Vec<bool>>> = Rc::default();
    let mut options = EvalOptions {
        matches: Some(Rc::new({
            let (learned, answers) = (learned.clone(), answers.clone());
            move |text, pattern| {
                let asked = learned.patterns.replace(learned.patterns.get() + 1);
                answers.borrow().get(asked).copied().ok_or_else(|| {
                    *learned.wanted.borrow_mut() = Some((pattern.to_owned(), text.to_owned()));
                    OrreryError::plain("pattern wanted")
                })
            }
        })),
        on_call: Some(Rc::new({
            let learned = learned.clone();
            move |name, args| {
                if ABSENCE_CHECKS.contains(&name)
                    && let Some(key) = args.first().and_then(artifact_key)
                {
                    learned.asked.borrow_mut().insert(key);
                }
            }
        })),
        ..EvalOptions::default()
    };
    let bounded: Rc<dyn Fn(&[JsValue]) -> Result<JsValue>> = Rc::new(|args| {
        let n = args.first().unwrap_or(&JsValue::Undefined).to_number();
        if n > f64::from(RANGE_LIMIT) {
            let message = format!("range() goes to {RANGE_LIMIT} at most");
            return Err(OrreryError::new(ErrorCode::ExpressionEval, message));
        }
        range(n)
    });
    options.functions.insert("range".to_owned(), bounded);

    loop {
        learned.forget();
        let holds = evaluate_condition(&grader.when, &context, &options);
        match learned.fault.get() {
            None => {}
            Some(Fault::BodyUnreadable) => return ungraded("the text of an artifact it reads could not be read"),
            Some(Fault::NoText) => return ungraded("the expression failed"),
        }
        let wanted = learned.wanted.borrow_mut().take();
        if let Some((pattern, text)) = wanted {
            match patterns.test(&pattern, &text, false).await {
                Ok(answer) => answers.borrow_mut().push(answer),
                Err(problem) => return pattern_problem(problem),
            }
            continue;
        }
        return match holds {
            Err(error) if error.is_orrery() => ungraded(format!("the expression failed: {}", error.message())),
            Err(_) => ungraded("the expression failed"),
            Ok(false) => fail(format!("it is not true that {}", grader.when)),
            Ok(true) => {
                let (read, asked) = (learned.read.borrow(), learned.asked.borrow());
                let unread: Vec<&str> = read.difference(&asked).map(String::as_str).collect();
                if unread.is_empty() {
                    pass(format!("it is true that {}", grader.when))
                } else {
                    let unread = unread.join(", ");
                    ungraded(format!(
                        "the run did not make {unread}; use exists() if that is expected"
                    ))
                }
            }
        };
    }
}
