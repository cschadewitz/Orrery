//! Generated from packages/daemon/src/methods.ts by rust/schema-export. Do not edit.

use orrery_schema::SchemaTable;

/// `hello`
pub static HELLO: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1850)]);
/// `runsList`
pub static RUNS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 70)]);
/// `runsGet`
pub static RUNS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 94)]);
/// `runsEvents`
pub static RUNS_EVENTS: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 115)]);
/// `inputsList`
pub static INPUTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 307)]);
/// `claimsList`
pub static CLAIMS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 188)]);
/// `artifactsList`
pub static ARTIFACTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1536)]);
/// `artifactsGet`
pub static ARTIFACTS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1540)]);
/// `search`
pub static SEARCH: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1837)]);
/// `workflowsList`
pub static WORKFLOWS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1312)]);
/// `workflowsGet`
pub static WORKFLOWS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1315)]);
/// `configGet`
pub static CONFIG_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 436)]);
/// `plansList`
pub static PLANS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 323)]);
/// `planGet`
pub static PLAN_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 326)]);
/// `itemsList`
pub static ITEMS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 336)]);
/// `scheduleGet`
pub static SCHEDULE_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 355)]);
/// `scheduleExplain`
pub static SCHEDULE_EXPLAIN: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 357)]);
/// `dependenciesList`
pub static DEPENDENCIES_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 371)]);
/// `risksList`
pub static RISKS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 378)]);
/// `decisionsList`
pub static DECISIONS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 389)]);
/// `journalList`
pub static JOURNAL_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 393)]);
/// `workflowsValidateInputs`
pub static WORKFLOWS_VALIDATE_INPUTS: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 624)]);
/// `inputsAnswer`
pub static INPUTS_ANSWER: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 125)]);
/// `runsResume`
pub static RUNS_RESUME: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 133)]);
/// `runsCancel`
pub static RUNS_CANCEL: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 135)]);
/// `runsLiveSession`
pub static RUNS_LIVE_SESSION: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1789)]);
/// `runsControlSession`
pub static RUNS_CONTROL_SESSION: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1792)]);
/// `runsDryRunReport`
pub static RUNS_DRY_RUN_REPORT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1669)]);
/// `runsRecovery`
pub static RUNS_RECOVERY: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1807)]);
/// `runsReviewEffect`
pub static RUNS_REVIEW_EFFECT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1809)]);
/// `runsRestoreFiles`
pub static RUNS_RESTORE_FILES: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1811)]);
/// `runsStart`
pub static RUNS_START: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 138)]);
/// `configApply`
pub static CONFIG_APPLY: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 439)]);
/// `configSet`
pub static CONFIG_SET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 466)]);
/// `permissionsSaveJudgedRule`
pub static PERMISSIONS_SAVE_JUDGED_RULE: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 477)]);
/// `dependenciesWaive`
pub static DEPENDENCIES_WAIVE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1820)]);
/// `decisionsDecide`
pub static DECISIONS_DECIDE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1822)]);
/// `decisionsReopen`
pub static DECISIONS_REOPEN: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1824)]);
/// `risksUpdate`
pub static RISKS_UPDATE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1826)]);
/// `claimsRelease`
pub static CLAIMS_RELEASE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 192)]);
/// `agentsList`
pub static AGENTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 216)]);
/// `agentsPing`
pub static AGENTS_PING: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 222)]);
/// `subscribe`
pub static SUBSCRIBE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1304)]);
/// `unsubscribe`
pub static UNSUBSCRIBE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1306)]);
/// `methods`
pub static METHODS: SchemaTable = SchemaTable::new(&[
    ("hello/params", &orrery_protocol::generated::GRAPH, 1850),
    ("runs.list/params", &orrery_protocol::generated::GRAPH, 70),
    ("runs.get/params", &orrery_protocol::generated::GRAPH, 94),
    ("runs.events/params", &orrery_protocol::generated::GRAPH, 115),
    ("inputs.list/params", &orrery_protocol::generated::GRAPH, 307),
    ("claims.list/params", &orrery_protocol::generated::GRAPH, 188),
    ("artifacts.list/params", &orrery_protocol::generated::GRAPH, 1536),
    ("artifacts.get/params", &orrery_protocol::generated::GRAPH, 1540),
    ("workflows.list/params", &orrery_protocol::generated::GRAPH, 1312),
    ("workflows.get/params", &orrery_protocol::generated::GRAPH, 1315),
    ("search/params", &orrery_protocol::generated::GRAPH, 1837),
    ("runs.recovery/params", &orrery_protocol::generated::GRAPH, 1807),
    ("runs.dryRunReport/params", &orrery_protocol::generated::GRAPH, 1669),
]);
/// `configMethods`
pub static CONFIG_METHODS: SchemaTable =
    SchemaTable::new(&[("config.get/params", &orrery_protocol::generated::GRAPH, 436)]);
/// `configControlMethods`
pub static CONFIG_CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("config.set/params", &orrery_protocol::generated::GRAPH, 466),
    (
        "permissions.saveJudgedRule/params",
        &orrery_protocol::generated::GRAPH,
        477,
    ),
]);
/// `planMethods`
pub static PLAN_METHODS: SchemaTable = SchemaTable::new(&[
    ("plans.list/params", &orrery_protocol::generated::GRAPH, 323),
    ("plan.get/params", &orrery_protocol::generated::GRAPH, 326),
    ("items.list/params", &orrery_protocol::generated::GRAPH, 336),
    ("schedule.get/params", &orrery_protocol::generated::GRAPH, 355),
    ("schedule.explain/params", &orrery_protocol::generated::GRAPH, 357),
    ("dependencies.list/params", &orrery_protocol::generated::GRAPH, 371),
    ("risks.list/params", &orrery_protocol::generated::GRAPH, 378),
    ("decisions.list/params", &orrery_protocol::generated::GRAPH, 389),
    ("journal.list/params", &orrery_protocol::generated::GRAPH, 393),
]);
/// `controlMethods`
pub static CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("inputs.answer/params", &orrery_protocol::generated::GRAPH, 125),
    ("runs.resume/params", &orrery_protocol::generated::GRAPH, 133),
    ("runs.cancel/params", &orrery_protocol::generated::GRAPH, 135),
    ("runs.liveSession/params", &orrery_protocol::generated::GRAPH, 1789),
    ("runs.controlSession/params", &orrery_protocol::generated::GRAPH, 1792),
    ("runs.start/params", &orrery_protocol::generated::GRAPH, 138),
    ("runs.reviewEffect/params", &orrery_protocol::generated::GRAPH, 1809),
    ("runs.restoreFiles/params", &orrery_protocol::generated::GRAPH, 1811),
    ("claims.release/params", &orrery_protocol::generated::GRAPH, 192),
]);
/// `planControlMethods`
pub static PLAN_CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("dependencies.waive/params", &orrery_protocol::generated::GRAPH, 1820),
    ("decisions.decide/params", &orrery_protocol::generated::GRAPH, 1822),
    ("decisions.reopen/params", &orrery_protocol::generated::GRAPH, 1824),
    ("risks.update/params", &orrery_protocol::generated::GRAPH, 1826),
]);
/// `agentsDetect`
pub static AGENTS_DETECT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 233)]);
/// `agentMethods`
pub static AGENT_METHODS: SchemaTable = SchemaTable::new(&[
    ("agents.list/params", &orrery_protocol::generated::GRAPH, 216),
    ("agents.ping/params", &orrery_protocol::generated::GRAPH, 222),
    ("agents.detect/params", &orrery_protocol::generated::GRAPH, 233),
]);
