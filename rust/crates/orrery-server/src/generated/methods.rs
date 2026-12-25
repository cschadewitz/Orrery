//! Generated from packages/daemon/src/methods.ts by rust/schema-export. Do not edit.

use orrery_schema::SchemaTable;

/// `hello`
pub static HELLO: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1847)]);
/// `runsList`
pub static RUNS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 68)]);
/// `runsGet`
pub static RUNS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 92)]);
/// `runsEvents`
pub static RUNS_EVENTS: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 113)]);
/// `inputsList`
pub static INPUTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 305)]);
/// `claimsList`
pub static CLAIMS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 186)]);
/// `artifactsList`
pub static ARTIFACTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1533)]);
/// `artifactsGet`
pub static ARTIFACTS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1537)]);
/// `search`
pub static SEARCH: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1834)]);
/// `workflowsList`
pub static WORKFLOWS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1309)]);
/// `workflowsGet`
pub static WORKFLOWS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1312)]);
/// `configGet`
pub static CONFIG_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 434)]);
/// `plansList`
pub static PLANS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 321)]);
/// `planGet`
pub static PLAN_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 324)]);
/// `itemsList`
pub static ITEMS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 334)]);
/// `scheduleGet`
pub static SCHEDULE_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 353)]);
/// `scheduleExplain`
pub static SCHEDULE_EXPLAIN: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 355)]);
/// `dependenciesList`
pub static DEPENDENCIES_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 369)]);
/// `risksList`
pub static RISKS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 376)]);
/// `decisionsList`
pub static DECISIONS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 387)]);
/// `journalList`
pub static JOURNAL_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 391)]);
/// `workflowsValidateInputs`
pub static WORKFLOWS_VALIDATE_INPUTS: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 622)]);
/// `inputsAnswer`
pub static INPUTS_ANSWER: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 123)]);
/// `runsResume`
pub static RUNS_RESUME: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 131)]);
/// `runsCancel`
pub static RUNS_CANCEL: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 133)]);
/// `runsLiveSession`
pub static RUNS_LIVE_SESSION: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1786)]);
/// `runsControlSession`
pub static RUNS_CONTROL_SESSION: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1789)]);
/// `runsDryRunReport`
pub static RUNS_DRY_RUN_REPORT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1666)]);
/// `runsRecovery`
pub static RUNS_RECOVERY: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1804)]);
/// `runsReviewEffect`
pub static RUNS_REVIEW_EFFECT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1806)]);
/// `runsRestoreFiles`
pub static RUNS_RESTORE_FILES: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1808)]);
/// `runsStart`
pub static RUNS_START: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 136)]);
/// `configApply`
pub static CONFIG_APPLY: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 437)]);
/// `configSet`
pub static CONFIG_SET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 464)]);
/// `permissionsSaveJudgedRule`
pub static PERMISSIONS_SAVE_JUDGED_RULE: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 475)]);
/// `dependenciesWaive`
pub static DEPENDENCIES_WAIVE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1817)]);
/// `decisionsDecide`
pub static DECISIONS_DECIDE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1819)]);
/// `decisionsReopen`
pub static DECISIONS_REOPEN: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1821)]);
/// `risksUpdate`
pub static RISKS_UPDATE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1823)]);
/// `claimsRelease`
pub static CLAIMS_RELEASE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 190)]);
/// `agentsList`
pub static AGENTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 214)]);
/// `agentsPing`
pub static AGENTS_PING: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 220)]);
/// `subscribe`
pub static SUBSCRIBE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1301)]);
/// `unsubscribe`
pub static UNSUBSCRIBE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1303)]);
/// `methods`
pub static METHODS: SchemaTable = SchemaTable::new(&[
    ("hello/params", &orrery_protocol::generated::GRAPH, 1847),
    ("runs.list/params", &orrery_protocol::generated::GRAPH, 68),
    ("runs.get/params", &orrery_protocol::generated::GRAPH, 92),
    ("runs.events/params", &orrery_protocol::generated::GRAPH, 113),
    ("inputs.list/params", &orrery_protocol::generated::GRAPH, 305),
    ("claims.list/params", &orrery_protocol::generated::GRAPH, 186),
    ("artifacts.list/params", &orrery_protocol::generated::GRAPH, 1533),
    ("artifacts.get/params", &orrery_protocol::generated::GRAPH, 1537),
    ("workflows.list/params", &orrery_protocol::generated::GRAPH, 1309),
    ("workflows.get/params", &orrery_protocol::generated::GRAPH, 1312),
    ("search/params", &orrery_protocol::generated::GRAPH, 1834),
    ("runs.recovery/params", &orrery_protocol::generated::GRAPH, 1804),
    ("runs.dryRunReport/params", &orrery_protocol::generated::GRAPH, 1666),
]);
/// `configMethods`
pub static CONFIG_METHODS: SchemaTable =
    SchemaTable::new(&[("config.get/params", &orrery_protocol::generated::GRAPH, 434)]);
/// `configControlMethods`
pub static CONFIG_CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("config.set/params", &orrery_protocol::generated::GRAPH, 464),
    (
        "permissions.saveJudgedRule/params",
        &orrery_protocol::generated::GRAPH,
        475,
    ),
]);
/// `planMethods`
pub static PLAN_METHODS: SchemaTable = SchemaTable::new(&[
    ("plans.list/params", &orrery_protocol::generated::GRAPH, 321),
    ("plan.get/params", &orrery_protocol::generated::GRAPH, 324),
    ("items.list/params", &orrery_protocol::generated::GRAPH, 334),
    ("schedule.get/params", &orrery_protocol::generated::GRAPH, 353),
    ("schedule.explain/params", &orrery_protocol::generated::GRAPH, 355),
    ("dependencies.list/params", &orrery_protocol::generated::GRAPH, 369),
    ("risks.list/params", &orrery_protocol::generated::GRAPH, 376),
    ("decisions.list/params", &orrery_protocol::generated::GRAPH, 387),
    ("journal.list/params", &orrery_protocol::generated::GRAPH, 391),
]);
/// `controlMethods`
pub static CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("inputs.answer/params", &orrery_protocol::generated::GRAPH, 123),
    ("runs.resume/params", &orrery_protocol::generated::GRAPH, 131),
    ("runs.cancel/params", &orrery_protocol::generated::GRAPH, 133),
    ("runs.liveSession/params", &orrery_protocol::generated::GRAPH, 1786),
    ("runs.controlSession/params", &orrery_protocol::generated::GRAPH, 1789),
    ("runs.start/params", &orrery_protocol::generated::GRAPH, 136),
    ("runs.reviewEffect/params", &orrery_protocol::generated::GRAPH, 1806),
    ("runs.restoreFiles/params", &orrery_protocol::generated::GRAPH, 1808),
    ("claims.release/params", &orrery_protocol::generated::GRAPH, 190),
]);
/// `planControlMethods`
pub static PLAN_CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("dependencies.waive/params", &orrery_protocol::generated::GRAPH, 1817),
    ("decisions.decide/params", &orrery_protocol::generated::GRAPH, 1819),
    ("decisions.reopen/params", &orrery_protocol::generated::GRAPH, 1821),
    ("risks.update/params", &orrery_protocol::generated::GRAPH, 1823),
]);
/// `agentsDetect`
pub static AGENTS_DETECT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 231)]);
/// `agentMethods`
pub static AGENT_METHODS: SchemaTable = SchemaTable::new(&[
    ("agents.list/params", &orrery_protocol::generated::GRAPH, 214),
    ("agents.ping/params", &orrery_protocol::generated::GRAPH, 220),
    ("agents.detect/params", &orrery_protocol::generated::GRAPH, 231),
]);
