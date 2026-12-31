//! Generated from packages/daemon/src/methods.ts by rust/schema-export. Do not edit.

use orrery_schema::SchemaTable;

/// `hello`
pub static HELLO: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1962)]);
/// `runsList`
pub static RUNS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 73)]);
/// `runsGet`
pub static RUNS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 97)]);
/// `runsEvents`
pub static RUNS_EVENTS: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 118)]);
/// `inputsList`
pub static INPUTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 316)]);
/// `claimsList`
pub static CLAIMS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 195)]);
/// `artifactsList`
pub static ARTIFACTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1549)]);
/// `artifactsGet`
pub static ARTIFACTS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1553)]);
/// `search`
pub static SEARCH: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1950)]);
/// `workflowsList`
pub static WORKFLOWS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1322)]);
/// `workflowsGet`
pub static WORKFLOWS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1325)]);
/// `configGet`
pub static CONFIG_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 445)]);
/// `plansList`
pub static PLANS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 332)]);
/// `planGet`
pub static PLAN_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 335)]);
/// `itemsList`
pub static ITEMS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 345)]);
/// `scheduleGet`
pub static SCHEDULE_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 364)]);
/// `scheduleExplain`
pub static SCHEDULE_EXPLAIN: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 366)]);
/// `dependenciesList`
pub static DEPENDENCIES_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 380)]);
/// `risksList`
pub static RISKS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 387)]);
/// `decisionsList`
pub static DECISIONS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 398)]);
/// `journalList`
pub static JOURNAL_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 402)]);
/// `workflowsValidateInputs`
pub static WORKFLOWS_VALIDATE_INPUTS: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 633)]);
/// `inputsAnswer`
pub static INPUTS_ANSWER: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 128)]);
/// `runsResume`
pub static RUNS_RESUME: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 136)]);
/// `runsCancel`
pub static RUNS_CANCEL: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 138)]);
/// `runsLiveSession`
pub static RUNS_LIVE_SESSION: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1903)]);
/// `runsControlSession`
pub static RUNS_CONTROL_SESSION: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1906)]);
/// `runsDryRunReport`
pub static RUNS_DRY_RUN_REPORT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1682)]);
/// `runsRecovery`
pub static RUNS_RECOVERY: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1921)]);
/// `runsReviewEffect`
pub static RUNS_REVIEW_EFFECT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1923)]);
/// `runsRestoreFiles`
pub static RUNS_RESTORE_FILES: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1925)]);
/// `runsStart`
pub static RUNS_START: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 145)]);
/// `configApply`
pub static CONFIG_APPLY: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 448)]);
/// `configSet`
pub static CONFIG_SET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 475)]);
/// `permissionsSaveJudgedRule`
pub static PERMISSIONS_SAVE_JUDGED_RULE: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 486)]);
/// `dependenciesWaive`
pub static DEPENDENCIES_WAIVE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1934)]);
/// `decisionsDecide`
pub static DECISIONS_DECIDE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1936)]);
/// `decisionsReopen`
pub static DECISIONS_REOPEN: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1938)]);
/// `risksUpdate`
pub static RISKS_UPDATE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1940)]);
/// `claimsRelease`
pub static CLAIMS_RELEASE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 199)]);
/// `agentsList`
pub static AGENTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 223)]);
/// `agentsPing`
pub static AGENTS_PING: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 229)]);
/// `subscribe`
pub static SUBSCRIBE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1314)]);
/// `unsubscribe`
pub static UNSUBSCRIBE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1316)]);
/// `methods`
pub static METHODS: SchemaTable = SchemaTable::new(&[
    ("hello/params", &orrery_protocol::generated::GRAPH, 1962),
    ("runs.list/params", &orrery_protocol::generated::GRAPH, 73),
    ("runs.get/params", &orrery_protocol::generated::GRAPH, 97),
    ("runs.events/params", &orrery_protocol::generated::GRAPH, 118),
    ("inputs.list/params", &orrery_protocol::generated::GRAPH, 316),
    ("claims.list/params", &orrery_protocol::generated::GRAPH, 195),
    ("artifacts.list/params", &orrery_protocol::generated::GRAPH, 1549),
    ("artifacts.get/params", &orrery_protocol::generated::GRAPH, 1553),
    ("workflows.list/params", &orrery_protocol::generated::GRAPH, 1322),
    ("workflows.get/params", &orrery_protocol::generated::GRAPH, 1325),
    ("search/params", &orrery_protocol::generated::GRAPH, 1950),
    ("runs.recovery/params", &orrery_protocol::generated::GRAPH, 1921),
    ("runs.dryRunReport/params", &orrery_protocol::generated::GRAPH, 1682),
]);
/// `configMethods`
pub static CONFIG_METHODS: SchemaTable =
    SchemaTable::new(&[("config.get/params", &orrery_protocol::generated::GRAPH, 445)]);
/// `configControlMethods`
pub static CONFIG_CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("config.set/params", &orrery_protocol::generated::GRAPH, 475),
    (
        "permissions.saveJudgedRule/params",
        &orrery_protocol::generated::GRAPH,
        486,
    ),
]);
/// `planMethods`
pub static PLAN_METHODS: SchemaTable = SchemaTable::new(&[
    ("plans.list/params", &orrery_protocol::generated::GRAPH, 332),
    ("plan.get/params", &orrery_protocol::generated::GRAPH, 335),
    ("items.list/params", &orrery_protocol::generated::GRAPH, 345),
    ("schedule.get/params", &orrery_protocol::generated::GRAPH, 364),
    ("schedule.explain/params", &orrery_protocol::generated::GRAPH, 366),
    ("dependencies.list/params", &orrery_protocol::generated::GRAPH, 380),
    ("risks.list/params", &orrery_protocol::generated::GRAPH, 387),
    ("decisions.list/params", &orrery_protocol::generated::GRAPH, 398),
    ("journal.list/params", &orrery_protocol::generated::GRAPH, 402),
]);
/// `controlMethods`
pub static CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("inputs.answer/params", &orrery_protocol::generated::GRAPH, 128),
    ("runs.resume/params", &orrery_protocol::generated::GRAPH, 136),
    ("runs.cancel/params", &orrery_protocol::generated::GRAPH, 138),
    ("runs.liveSession/params", &orrery_protocol::generated::GRAPH, 1903),
    ("runs.controlSession/params", &orrery_protocol::generated::GRAPH, 1906),
    ("runs.start/params", &orrery_protocol::generated::GRAPH, 145),
    ("runs.reviewEffect/params", &orrery_protocol::generated::GRAPH, 1923),
    ("runs.restoreFiles/params", &orrery_protocol::generated::GRAPH, 1925),
    ("claims.release/params", &orrery_protocol::generated::GRAPH, 199),
]);
/// `planControlMethods`
pub static PLAN_CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("dependencies.waive/params", &orrery_protocol::generated::GRAPH, 1934),
    ("decisions.decide/params", &orrery_protocol::generated::GRAPH, 1936),
    ("decisions.reopen/params", &orrery_protocol::generated::GRAPH, 1938),
    ("risks.update/params", &orrery_protocol::generated::GRAPH, 1940),
]);
/// `agentsDetect`
pub static AGENTS_DETECT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 240)]);
/// `agentMethods`
pub static AGENT_METHODS: SchemaTable = SchemaTable::new(&[
    ("agents.list/params", &orrery_protocol::generated::GRAPH, 223),
    ("agents.ping/params", &orrery_protocol::generated::GRAPH, 229),
    ("agents.detect/params", &orrery_protocol::generated::GRAPH, 240),
]);
