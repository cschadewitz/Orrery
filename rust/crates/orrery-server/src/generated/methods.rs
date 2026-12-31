//! Generated from packages/daemon/src/methods.ts by rust/schema-export. Do not edit.

use orrery_schema::SchemaTable;

/// `hello`
pub static HELLO: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1968)]);
/// `runsList`
pub static RUNS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 75)]);
/// `runsGet`
pub static RUNS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 99)]);
/// `runsEvents`
pub static RUNS_EVENTS: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 120)]);
/// `inputsList`
pub static INPUTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 318)]);
/// `claimsList`
pub static CLAIMS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 197)]);
/// `artifactsList`
pub static ARTIFACTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1553)]);
/// `artifactsGet`
pub static ARTIFACTS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1557)]);
/// `search`
pub static SEARCH: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1956)]);
/// `workflowsList`
pub static WORKFLOWS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1326)]);
/// `workflowsGet`
pub static WORKFLOWS_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1329)]);
/// `configGet`
pub static CONFIG_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 447)]);
/// `plansList`
pub static PLANS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 334)]);
/// `planGet`
pub static PLAN_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 337)]);
/// `itemsList`
pub static ITEMS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 347)]);
/// `scheduleGet`
pub static SCHEDULE_GET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 366)]);
/// `scheduleExplain`
pub static SCHEDULE_EXPLAIN: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 368)]);
/// `dependenciesList`
pub static DEPENDENCIES_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 382)]);
/// `risksList`
pub static RISKS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 389)]);
/// `decisionsList`
pub static DECISIONS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 400)]);
/// `journalList`
pub static JOURNAL_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 404)]);
/// `workflowsValidateInputs`
pub static WORKFLOWS_VALIDATE_INPUTS: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 637)]);
/// `inputsAnswer`
pub static INPUTS_ANSWER: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 130)]);
/// `runsResume`
pub static RUNS_RESUME: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 138)]);
/// `runsCancel`
pub static RUNS_CANCEL: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 140)]);
/// `runsLiveSession`
pub static RUNS_LIVE_SESSION: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1909)]);
/// `runsControlSession`
pub static RUNS_CONTROL_SESSION: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1912)]);
/// `runsDryRunReport`
pub static RUNS_DRY_RUN_REPORT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1686)]);
/// `runsRecovery`
pub static RUNS_RECOVERY: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1927)]);
/// `runsReviewEffect`
pub static RUNS_REVIEW_EFFECT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1929)]);
/// `runsRestoreFiles`
pub static RUNS_RESTORE_FILES: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1931)]);
/// `runsStart`
pub static RUNS_START: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 147)]);
/// `configApply`
pub static CONFIG_APPLY: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 450)]);
/// `configSet`
pub static CONFIG_SET: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 477)]);
/// `permissionsSaveJudgedRule`
pub static PERMISSIONS_SAVE_JUDGED_RULE: SchemaTable =
    SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 488)]);
/// `dependenciesWaive`
pub static DEPENDENCIES_WAIVE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1940)]);
/// `decisionsDecide`
pub static DECISIONS_DECIDE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1942)]);
/// `decisionsReopen`
pub static DECISIONS_REOPEN: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1944)]);
/// `risksUpdate`
pub static RISKS_UPDATE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1946)]);
/// `claimsRelease`
pub static CLAIMS_RELEASE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 201)]);
/// `agentsList`
pub static AGENTS_LIST: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 225)]);
/// `agentsPing`
pub static AGENTS_PING: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 231)]);
/// `subscribe`
pub static SUBSCRIBE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1318)]);
/// `unsubscribe`
pub static UNSUBSCRIBE: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 1320)]);
/// `methods`
pub static METHODS: SchemaTable = SchemaTable::new(&[
    ("hello/params", &orrery_protocol::generated::GRAPH, 1968),
    ("runs.list/params", &orrery_protocol::generated::GRAPH, 75),
    ("runs.get/params", &orrery_protocol::generated::GRAPH, 99),
    ("runs.events/params", &orrery_protocol::generated::GRAPH, 120),
    ("inputs.list/params", &orrery_protocol::generated::GRAPH, 318),
    ("claims.list/params", &orrery_protocol::generated::GRAPH, 197),
    ("artifacts.list/params", &orrery_protocol::generated::GRAPH, 1553),
    ("artifacts.get/params", &orrery_protocol::generated::GRAPH, 1557),
    ("workflows.list/params", &orrery_protocol::generated::GRAPH, 1326),
    ("workflows.get/params", &orrery_protocol::generated::GRAPH, 1329),
    ("search/params", &orrery_protocol::generated::GRAPH, 1956),
    ("runs.recovery/params", &orrery_protocol::generated::GRAPH, 1927),
    ("runs.dryRunReport/params", &orrery_protocol::generated::GRAPH, 1686),
]);
/// `configMethods`
pub static CONFIG_METHODS: SchemaTable =
    SchemaTable::new(&[("config.get/params", &orrery_protocol::generated::GRAPH, 447)]);
/// `configControlMethods`
pub static CONFIG_CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("config.set/params", &orrery_protocol::generated::GRAPH, 477),
    (
        "permissions.saveJudgedRule/params",
        &orrery_protocol::generated::GRAPH,
        488,
    ),
]);
/// `planMethods`
pub static PLAN_METHODS: SchemaTable = SchemaTable::new(&[
    ("plans.list/params", &orrery_protocol::generated::GRAPH, 334),
    ("plan.get/params", &orrery_protocol::generated::GRAPH, 337),
    ("items.list/params", &orrery_protocol::generated::GRAPH, 347),
    ("schedule.get/params", &orrery_protocol::generated::GRAPH, 366),
    ("schedule.explain/params", &orrery_protocol::generated::GRAPH, 368),
    ("dependencies.list/params", &orrery_protocol::generated::GRAPH, 382),
    ("risks.list/params", &orrery_protocol::generated::GRAPH, 389),
    ("decisions.list/params", &orrery_protocol::generated::GRAPH, 400),
    ("journal.list/params", &orrery_protocol::generated::GRAPH, 404),
]);
/// `controlMethods`
pub static CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("inputs.answer/params", &orrery_protocol::generated::GRAPH, 130),
    ("runs.resume/params", &orrery_protocol::generated::GRAPH, 138),
    ("runs.cancel/params", &orrery_protocol::generated::GRAPH, 140),
    ("runs.liveSession/params", &orrery_protocol::generated::GRAPH, 1909),
    ("runs.controlSession/params", &orrery_protocol::generated::GRAPH, 1912),
    ("runs.start/params", &orrery_protocol::generated::GRAPH, 147),
    ("runs.reviewEffect/params", &orrery_protocol::generated::GRAPH, 1929),
    ("runs.restoreFiles/params", &orrery_protocol::generated::GRAPH, 1931),
    ("claims.release/params", &orrery_protocol::generated::GRAPH, 201),
]);
/// `planControlMethods`
pub static PLAN_CONTROL_METHODS: SchemaTable = SchemaTable::new(&[
    ("dependencies.waive/params", &orrery_protocol::generated::GRAPH, 1940),
    ("decisions.decide/params", &orrery_protocol::generated::GRAPH, 1942),
    ("decisions.reopen/params", &orrery_protocol::generated::GRAPH, 1944),
    ("risks.update/params", &orrery_protocol::generated::GRAPH, 1946),
]);
/// `agentsDetect`
pub static AGENTS_DETECT: SchemaTable = SchemaTable::new(&[("params", &orrery_protocol::generated::GRAPH, 242)]);
/// `agentMethods`
pub static AGENT_METHODS: SchemaTable = SchemaTable::new(&[
    ("agents.list/params", &orrery_protocol::generated::GRAPH, 225),
    ("agents.ping/params", &orrery_protocol::generated::GRAPH, 231),
    ("agents.detect/params", &orrery_protocol::generated::GRAPH, 242),
]);
