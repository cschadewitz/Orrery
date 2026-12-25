//! Generated from packages/daemon/src/methods.ts by rust/schema-export. Do not edit.

use orrery_schema::SchemaTable;

/// `hello`
pub static HELLO: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1869)]);
/// `runsList`
pub static RUNS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 73)]);
/// `runsGet`
pub static RUNS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 97)]);
/// `runsEvents`
pub static RUNS_EVENTS: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 118)]);
/// `inputsList`
pub static INPUTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 312)]);
/// `claimsList`
pub static CLAIMS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 193)]);
/// `artifactsList`
pub static ARTIFACTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1541)]);
/// `artifactsGet`
pub static ARTIFACTS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1545)]);
/// `search`
pub static SEARCH: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1857)]);
/// `workflowsList`
pub static WORKFLOWS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1317)]);
/// `workflowsGet`
pub static WORKFLOWS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1320)]);
/// `configGet`
pub static CONFIG_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 441)]);
/// `plansList`
pub static PLANS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 328)]);
/// `planGet`
pub static PLAN_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 331)]);
/// `itemsList`
pub static ITEMS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 341)]);
/// `scheduleGet`
pub static SCHEDULE_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 360)]);
/// `scheduleExplain`
pub static SCHEDULE_EXPLAIN: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 362)]);
/// `dependenciesList`
pub static DEPENDENCIES_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 376)]);
/// `risksList`
pub static RISKS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 383)]);
/// `decisionsList`
pub static DECISIONS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 394)]);
/// `journalList`
pub static JOURNAL_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 398)]);
/// `workflowsValidateInputs`
pub static WORKFLOWS_VALIDATE_INPUTS: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 629)]);
/// `inputsAnswer`
pub static INPUTS_ANSWER: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 128)]);
/// `runsResume`
pub static RUNS_RESUME: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 136)]);
/// `runsCancel`
pub static RUNS_CANCEL: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 138)]);
/// `runsLiveSession`
pub static RUNS_LIVE_SESSION: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1809)]);
/// `runsControlSession`
pub static RUNS_CONTROL_SESSION: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1812)]);
/// `runsDryRunReport`
pub static RUNS_DRY_RUN_REPORT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1674)]);
/// `runsRecovery`
pub static RUNS_RECOVERY: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1827)]);
/// `runsReviewEffect`
pub static RUNS_REVIEW_EFFECT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1829)]);
/// `runsRestoreFiles`
pub static RUNS_RESTORE_FILES: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1831)]);
/// `runsStart`
pub static RUNS_START: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 143)]);
/// `configApply`
pub static CONFIG_APPLY: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 444)]);
/// `configSet`
pub static CONFIG_SET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 471)]);
/// `permissionsSaveJudgedRule`
pub static PERMISSIONS_SAVE_JUDGED_RULE: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 482)]);
/// `dependenciesWaive`
pub static DEPENDENCIES_WAIVE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1840)]);
/// `decisionsDecide`
pub static DECISIONS_DECIDE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1842)]);
/// `decisionsReopen`
pub static DECISIONS_REOPEN: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1844)]);
/// `risksUpdate`
pub static RISKS_UPDATE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1846)]);
/// `claimsRelease`
pub static CLAIMS_RELEASE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 197)]);
/// `agentsList`
pub static AGENTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 221)]);
/// `agentsPing`
pub static AGENTS_PING: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 227)]);
/// `subscribe`
pub static SUBSCRIBE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1309)]);
/// `unsubscribe`
pub static UNSUBSCRIBE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1311)]);
/// `methods`
pub static METHODS: SchemaTable = SchemaTable::new(&[
    ("hello/params", &orrery_protocol::generated::GRAPH, 1869),
    ("runs.list/params", &orrery_protocol::generated::GRAPH, 73),
    ("runs.get/params", &orrery_protocol::generated::GRAPH, 97),
    ("runs.events/params", &orrery_protocol::generated::GRAPH, 118),
    ("inputs.list/params", &orrery_protocol::generated::GRAPH, 312),
    ("claims.list/params", &orrery_protocol::generated::GRAPH, 193),
    ("artifacts.list/params", &orrery_protocol::generated::GRAPH, 1541),
    ("artifacts.get/params", &orrery_protocol::generated::GRAPH, 1545),
    ("workflows.list/params", &orrery_protocol::generated::GRAPH, 1317),
    ("workflows.get/params", &orrery_protocol::generated::GRAPH, 1320),
    ("search/params", &orrery_protocol::generated::GRAPH, 1857),
    ("runs.recovery/params", &orrery_protocol::generated::GRAPH, 1827),
    ("runs.dryRunReport/params", &orrery_protocol::generated::GRAPH, 1674),
]);
/// `configMethods`
pub static CONFIG_METHODS: SchemaTable =
    SchemaTable::new(&[("config.get/params", &orrery_protocol::generated::GRAPH, 441)]);
/// `configControlMethods`
pub static CONFIG_CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("config.set/params", &orrery_protocol::generated::GRAPH, 471),
    (
        "permissions.saveJudgedRule/params",
        &orrery_protocol::generated::GRAPH,
        482,
    ),
]);
/// `planMethods`
pub static PLAN_METHODS: SchemaTable = SchemaTable::new(&[
    ("plans.list/params", &orrery_protocol::generated::GRAPH, 328),
    ("plan.get/params", &orrery_protocol::generated::GRAPH, 331),
    ("items.list/params", &orrery_protocol::generated::GRAPH, 341),
    ("schedule.get/params", &orrery_protocol::generated::GRAPH, 360),
    ("schedule.explain/params", &orrery_protocol::generated::GRAPH, 362),
    ("dependencies.list/params", &orrery_protocol::generated::GRAPH, 376),
    ("risks.list/params", &orrery_protocol::generated::GRAPH, 383),
    ("decisions.list/params", &orrery_protocol::generated::GRAPH, 394),
    ("journal.list/params", &orrery_protocol::generated::GRAPH, 398),
]);
/// `controlMethods`
pub static CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("inputs.answer/params", &orrery_protocol::generated::GRAPH, 128),
    ("runs.resume/params", &orrery_protocol::generated::GRAPH, 136),
    ("runs.cancel/params", &orrery_protocol::generated::GRAPH, 138),
    ("runs.liveSession/params", &orrery_protocol::generated::GRAPH, 1809),
    ("runs.controlSession/params", &orrery_protocol::generated::GRAPH, 1812),
    ("runs.start/params", &orrery_protocol::generated::GRAPH, 143),
    ("runs.reviewEffect/params", &orrery_protocol::generated::GRAPH, 1829),
    ("runs.restoreFiles/params", &orrery_protocol::generated::GRAPH, 1831),
    ("claims.release/params", &orrery_protocol::generated::GRAPH, 197),
]);
/// `planControlMethods`
pub static PLAN_CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("dependencies.waive/params", &orrery_protocol::generated::GRAPH, 1840),
    ("decisions.decide/params", &orrery_protocol::generated::GRAPH, 1842),
    ("decisions.reopen/params", &orrery_protocol::generated::GRAPH, 1844),
    ("risks.update/params", &orrery_protocol::generated::GRAPH, 1846),
]);
/// `agentsDetect`
pub static AGENTS_DETECT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 238)]);
/// `agentMethods`
pub static AGENT_METHODS: SchemaTable = SchemaTable::new(&[
    ("agents.list/params", &orrery_protocol::generated::GRAPH, 221),
    ("agents.ping/params", &orrery_protocol::generated::GRAPH, 227),
    ("agents.detect/params", &orrery_protocol::generated::GRAPH, 238),
]);
