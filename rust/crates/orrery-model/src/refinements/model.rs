//! What the other schemas of the model call, from packages/core/src/config.ts and packages/core/src/model.

use orrery_js::json::{Value, to_value};
use orrery_schema::fields::{all_differ, field, has, items, number, read, text};
use orrery_schema::{Function, RefineCtx, path};

use super::agent::is_absolute_path;
use crate::config::{check_config, check_experimental_name};
use crate::elicitation::is_reserved;
use crate::feedback_triggers::*;
use crate::model_evals::EVAL_LIMITS;
use crate::planning::{check_dependency_ref, check_risk_matrix, complete_risk_matrix};
use crate::request::leaves_service_vars_alone;
use crate::run::to_gate_option;
use crate::workflow::check_workflow;
use crate::workflow_inputs::{check_input_declaration, check_input_schema};

pub(super) static FUNCTIONS: &[Function] = &[
    Function::issues(
        "core/src/config.ts#ExperimentalOptInsSchema",
        "494e307c2f07148b",
        check_experimental_name,
    ),
    Function::is("core/src/config.ts#MobilePushConfigSchema", "dea4d949c7c3876e", |url| {
        url.as_str().unwrap_or_default().starts_with("https://")
    }),
    Function::issues(
        "core/src/config.ts#OrreryConfigSchema",
        "4755af125f71986c",
        check_config,
    ),
    Function::is(
        "core/src/model/artifact.ts#StepCommandSchema",
        "243c7811c54fe17a",
        refine_feedback_argv,
    ),
    Function::is(
        "core/src/model/elicitation.ts#ElicitationFormSchema",
        "4b02880e6fa99f4e",
        |form| {
            !items(form, "fields")
                .iter()
                .any(|field| is_reserved(text(field, "key")))
        },
    ),
    Function::is(
        "core/src/model/elicitation.ts#ElicitationFormSchema.2",
        "78d3c7c709e91feb",
        |form| all_differ(items(form, "fields").iter().filter_map(|item| field(item, "key"))),
    ),
    Function::is("core/src/model/evals.ts#EvalCaseSchema", "06f595c418bd2077", |given| {
        given
            .as_object()
            .is_some_and(|given| given.len() <= EVAL_LIMITS.artifacts as usize)
    }),
    Function::issues(
        "core/src/model/evals.ts#EvalEventSchema",
        "a8db0803441bc200",
        |event, ctx| {
            if (text(event, "status") == "finished") != has(event, "outcome") {
                ctx.add_issue(path!["outcome"], "is given exactly when the status is finished");
            }
        },
    ),
    Function::issues(
        "core/src/model/evals.ts#FieldGraderSchema",
        "9d235274ef3e92d3",
        check_field_grader,
    ),
    Function::issues(
        "core/src/model/evals.ts#TextGraderSchema",
        "af153a645c844b2a",
        |grader, ctx| {
            if !["contains", "notContains", "matches"]
                .iter()
                .any(|key| has(grader, key))
            {
                ctx.add_message("give at least one of contains, notContains or matches");
            }
        },
    ),
    Function::issues(
        "core/src/model/evals.ts#UsageGraderSchema",
        "1abc0696c6a5b02f",
        |grader, ctx| {
            if !["maxTurns", "maxDurationMs", "maxCostUsd"]
                .iter()
                .any(|key| has(grader, key))
            {
                ctx.add_message("give at least one of maxTurns, maxDurationMs or maxCostUsd");
            }
        },
    ),
    Function::is(
        "core/src/model/feedback-triggers.ts#CalendarDay",
        "786c4d7d027e6fa6",
        refine_calendar_day,
    ),
    Function::is(
        "core/src/model/feedback-triggers.ts#FeedbackArgvSchema",
        "243c7811c54fe17a",
        refine_feedback_argv,
    ),
    Function::is(
        "core/src/model/feedback-triggers.ts#FeedbackArgvSchema.2",
        "78ef9981d8136e75",
        refine_feedback_argument,
    ),
    Function::issues(
        "core/src/model/feedback-triggers.ts#FeedbackBatchSchema",
        "9d87dd070339c6e4",
        refine_feedback_batch,
    ),
    Function::issues(
        "core/src/model/feedback-triggers.ts#FeedbackBindingSchema",
        "9b5bf8d55d23d2a4",
        refine_feedback_binding,
    ),
    Function::is(
        "core/src/model/feedback-triggers.ts#FeedbackBranchRefSchema",
        "ce8ad96d9f96612a",
        refine_feedback_branch_ref,
    ),
    Function::issues(
        "core/src/model/feedback-triggers.ts#FeedbackDispatchIntentSchema",
        "7d3de638cf33120d",
        refine_feedback_dispatch_intent,
    ),
    Function::issues(
        "core/src/model/feedback-triggers.ts#FeedbackEffectIntentSchema",
        "74486f8c9c090ed7",
        refine_feedback_effect_intent,
    ),
    Function::issues(
        "core/src/model/feedback-triggers.ts#FeedbackEffectOutcomeSchema",
        "f124a114e258bf4a",
        refine_feedback_effect_outcome,
    ),
    Function::issues(
        "core/src/model/feedback-triggers.ts#FeedbackEventSchema",
        "981c23aebc5d8f01",
        refine_feedback_event,
    ),
    Function::issues(
        "core/src/model/feedback-triggers.ts#FeedbackLaneSchema",
        "6c2408db5ae4942a",
        refine_feedback_lane,
    ),
    Function::is(
        "core/src/model/feedback-triggers.ts#FeedbackTriggersConfigSchema",
        "a31bba86dc366c99",
        refine_feedback_toolchain,
    ),
    Function::issues(
        "core/src/model/feedback-triggers.ts#FeedbackTriggersConfigSchema.2",
        "00b96d25a8dea5df",
        refine_feedback_toolchain_path,
    ),
    Function::is(
        "core/src/model/feedback-triggers.ts#FeedbackTriggersConfigSchema.3",
        "14e3ebb8f2d7b5c8",
        refine_feedback_scratch,
    ),
    Function::issues(
        "core/src/model/feedback-triggers.ts#FeedbackTriggersConfigSchema.4",
        "00abcfece1af81df",
        refine_feedback_scratch_path,
    ),
    Function::issues(
        "core/src/model/plan.ts#DependencyRefSchema",
        "c51805eb22d15774",
        |reference, ctx| match read(reference) {
            Ok(reference) => check_dependency_ref(&reference, ctx),
            Err(error) => ctx.add_message(error.to_string()),
        },
    ),
    Function::is("core/src/model/plan.ts#PlanKeySchema", "17e5fb753418fb5a", |key| {
        !key.as_str().unwrap_or_default().ends_with('-')
    }),
    Function::transform(
        "core/src/model/plan.ts#RiskMatrixConfigSchema",
        "7e666bbab44b0efa",
        |input, ctx| match read(&input) {
            Ok(input) => to_value(&complete_risk_matrix(&input)),
            Err(error) => {
                ctx.add_message(error.to_string());
                Value::Null
            }
        },
    ),
    Function::issues(
        "core/src/model/plan.ts#RiskMatrixConfigSchema.2",
        "71ee64ec36ab623b",
        |matrix, ctx| match read(matrix) {
            Ok(matrix) => check_risk_matrix(&matrix, ctx),
            Err(error) => ctx.add_message(error.to_string()),
        },
    ),
    Function::is(
        "core/src/model/request.ts#SubmissionCommandSchema",
        "7bafb682918905aa",
        leaves_service_vars_alone,
    ),
    Function::transform(
        "core/src/model/run.ts#toGateOption",
        "93c9ef5ffae32d24",
        |option, _| match option.as_str() {
            Some(name) => to_value(&to_gate_option(name)),
            None => option,
        },
    ),
    Function::is(
        "core/src/model/secrets.ts#fileSource",
        "76f9b9d6dd08e2de",
        is_absolute_path,
    ),
    Function::issues(
        "core/src/model/usage-ledger.ts#UsageEntrySchema",
        "083c0a402c1dc935",
        |entry, ctx| {
            if let Some(cost) = field(entry, "cost")
                && text(cost, "state") == "estimated"
                && text(cost, "method") == "price-list"
                && !has(cost, "pricing")
            {
                ctx.add_issue(path!["cost", "pricing"], "a price-list estimate names its price list");
            }
        },
    ),
    Function::is(
        "core/src/model/workflow.ts#StepLimitsSchema",
        "f313c8c3716890af",
        |limits| has(limits, "maxTurns") || has(limits, "maxBudgetUsd"),
    ),
    Function::issues(
        "core/src/model/workflow.ts#WorkflowDefinitionSchema",
        "e111e698b84997ce",
        check_workflow,
    ),
    Function::issues(
        "core/src/model/workflow-inputs.ts#DeclarationShape",
        "7ae6f420ab783a1d",
        check_input_declaration,
    ),
    Function::issues(
        "core/src/model/workflow-inputs.ts#WorkflowInputSchemaSchema",
        "4ddf424fa856b2f4",
        check_input_schema,
    ),
    Function::is(
        "core/src/model/workflow.ts#hookListField",
        "3f2ff2439a7fd854",
        Value::is_array,
    ),
];

fn check_field_grader(grader: &Value, ctx: &mut RefineCtx) {
    let bounded = has(grader, "min") || has(grader, "max");
    let ways = [has(grader, "equals"), has(grader, "oneOf"), bounded];
    if ways.iter().filter(|way| **way).count() != 1 {
        ctx.add_message("give exactly one of equals, oneOf, or min and/or max");
    }
    if number(grader, "min") > number(grader, "max") {
        ctx.add_issue(path!["min"], "min is greater than max");
    }
}
