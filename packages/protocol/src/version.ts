/**
 * Protocol versioning. `major` changes when an existing message changes shape or
 * meaning; `minor` when messages or fields are added. A client and a daemon are
 * compatible when their majors match and the daemon is at least as new as the client
 * (a newer client may ask for a method an older daemon does not have).
 */
import { z } from "zod";

export const ProtocolVersionSchema = z.object({
  major: z.number().int().nonnegative(),
  minor: z.number().int().nonnegative(),
});
export type ProtocolVersion = z.infer<typeof ProtocolVersionSchema>;

/**
 * The version this package speaks. Bump `minor` for additions, `major` for anything else.
 *
 * 1.4 adds the control methods (`inputs.answer`, `runs.resume`, `runs.cancel`, `runs.start`),
 * the agent methods (`agents.list`, `agents.ping`) and the `agent.changed` notification, and
 * widens `options` on `OpenInputView` and `input.opened` from `string[]` to `GateOption[]`.
 *
 * That widening is a *shape* change to an existing field, which this file's own rule calls a
 * major. It is a minor anyway, on one condition that holds today and is worth writing down:
 * every shipped client of `options` is built from this same commit (ADR 0008 - the app and
 * the daemon ship together), so no build in existence reads those two fields as strings. The
 * next widening of a field somebody outside this repository already parses is a major.
 *
 * 1.5 moves `agent.changed` into `NOTIFICATION_METHODS` and `DaemonNotification` (#241), and
 * adds `hostType` to `AgentView`. Both are additions by this file's own rule: a method joins
 * a list clients read by name, and an optional field joins a view. Nothing that was sent
 * before is sent differently - a 1.4 client's `parseNotification` dropped `agent.changed` as
 * a method it had never heard of, which is what it will go on doing.
 *
 * 1.6 adds `agent` to `OpenInputView` and to `input.opened` (#248): which agent's turn a
 * permission ask is holding open, and the host it runs on. An optional field joining two
 * existing views, so a minor by the rule above; nothing sent before is sent differently.
 * It is optional on the wire as well as in the rule - a workflow gate is nobody's agent -
 * so a client reads its absence as "no agent is blocked", never as a field that failed.
 *
 * 1.7 (2026-09-21) is the v0.5.0 wave: the configuration methods, the workflow viewer's wire
 * and the plan methods land together, each an addition by this file's own rule.
 *
 * The workflow viewer's wire (#174, for #177): the two read methods
 * `workflows.list` and `workflows.get` with `WorkflowSummaryView` and `WorkflowView` behind
 * them, an optional `traversal` on `RunsGetResult` - the nodes a run took, in order, with
 * their attempts and the edges between them - and the `workflows.changed` notification.
 * Three additions by this file's own rule: two methods joining `READ_METHODS`, one optional
 * field joining an existing result, one method joining `NOTIFICATION_METHODS`. Nothing sent
 * before is sent differently, and a 1.6 client reading a 1.7 daemon sees a `runs.get` with
 * one more key it ignores.
 *
 * `workflows.changed` is in the list with nothing emitting it, which is stated rather than
 * hidden: there is no workflow reload path in the runtime today (see its schema), so a
 * client may subscribe now and will hear one when v0.6.0's editor can honestly send it.
 *
 * The configuration methods - `config.get` in `READ_METHODS`,
 * `config.set` in `CONTROL_METHODS` - the `config.changed` notification, and the
 * `CONFIG_STALE` control error code (#174, #266). Additions by this file's own rule: two
 * methods, one notification method joining the list clients read by name, and one more code
 * in a list that was always documented as open-ended (`ProtocolErrorSchema.code` is a plain
 * string so a newer daemon's codes still parse). Nothing sent before is sent differently.
 *
 * The one thing worth saying out loud, because it is a capability decision and not a shape:
 * neither method mints a capability. `config.get` is answered under `runs.read` and
 * `config.set` under `runs.control`, so a 1.6 client that hid its write buttons on the
 * absence of `runs.control` goes on hiding exactly the right ones, and a `--read-only`
 * daemon omits `config.set` from `hello.methods` the way it omits the other four.
 *
 * The plan surface (#169): the nine reads `plans.list`, `plan.get`,
 * `items.list`, `schedule.get`, `schedule.explain`, `dependencies.list`, `risks.list`,
 * `decisions.list` and `journal.list`; the writes `dependencies.waive`, `decisions.decide`,
 * `decisions.reopen`, `risks.update` and `claims.release` (#88); and the `plan.changed`
 * notification. Every one of them is new - no message that was sent before is sent
 * differently - so a minor by this file's rule. A 1.6 client's `parseNotification` drops
 * `plan.changed` as a method it has never heard of, which is what it will go on doing, and a
 * 1.6 client reading `hello.methods` simply sees fourteen names it does not call.
 *
 * The plan surface *does* mint capabilities, unlike the configuration methods above:
 * `plan.read` and `plan.write` join `DAEMON_CAPABILITIES` in 1.7. They are not a `runs.read` /
 * `runs.control` restatement - a daemon can serve a store that has no plan in it at all, and
 * then answers the run methods and none of the plan ones - so a client that wants to know
 * whether to draw a plan surface has a question to ask that `runs.read` cannot answer. Both
 * are derived from what the daemon was actually built with rather than asserted, so a
 * capability and the methods behind it cannot disagree. Two new names in an enum a 1.6 client
 * reads by lookup: it finds the two it knows and ignores the rest.
 *
 * `EffectivePermissionRule.source` gains a third value, `default`, for the rules
 * `@orrery/agents` appends after both documents (#140). An addition to an enum inside a
 * `config.get` result, not a new field: 1.7 is the first version to carry `config.get` at all,
 * so no client has ever seen this field with only two values in it. It is deliberately not a
 * `ConfigDocument` - there is no file behind it and `config.set` cannot address it - and a
 * client that switches on the source shows it as the floor it is rather than as config
 * somebody wrote.
 */
/**
 * 1.8 adds maintenance admission and optional hello.processId for local supervisors (#306).
 * It is also the first version to advertise the v0.6.0 additive fields that landed under 1.7
 * (#312): `resultIsPreview` on a plan decision, `workflowPinned` on `runs.get`, `model` on a
 * run step, `pinned` on a workflow view, and the `WORKFLOW_VERSION_NOT_FOUND` answer for a
 * version that is neither on disk nor in the store's workflow-version store. All optional, so
 * a 1.7 client reads a 1.8 daemon as before.
 */
/** 1.9 adds authorized typed-input preflight, pinned launch guards, and authenticated local clients. */
/**
 * 1.10 combines durable Request admission/recovery, configuration generations and apply,
 * daemon workspace/boot identity, and owner-local live input fields and invalidation.
 * Methods and inputs.live remain conditional on wired providers and current authority.
 */
/**
 * 2.0 is the operator-runtime integration boundary. Protocol 1.10 clients validate
 * hello capabilities and event payloads with closed schemas: new operator/admission/
 * revision capabilities and `revision.recorded` are not safely ignorable additions.
 * Upgrade clients and daemons together. Optional feature methods still depend on
 * installed providers and caller authority; the major bump does not require them.
 */
/**
 * 2.1 opens the one-release compatibility window (#880): `hello` carries an optional
 * `fallback`, the previous-major version a client can also speak, and a daemon answers in
 * the highest protocol both sides share. An optional parameter, so a 2.0 daemon ignores it
 * and a 2.0 client never sends it; nothing sent before is sent differently.
 *
 * 2.1 also carries agent session slots (#873), unreleased alongside it: optional
 * `sessionSlots` on `hello` and `agents.list`, and the `agent-slot` value of
 * `step.waiting.on` (a plain string). Optional fields on open objects, so a 2.0 client strips
 * them and a 2.0 daemon never sends them. No capability is minted, because a 2.0 client parses
 * `hello.capabilities` with a closed enum; the fields' presence says whether a daemon has them.
 *
 * 2.1 also carries scoped capabilities (#335), unreleased alongside it: an optional
 * `capabilities` manifest (ids and sources only) on each launch selection in a preflight
 * result and in run provenance, and optional `capabilities` fields in config and workflow
 * documents. Optional fields again, stripped by a 2.0 peer.
 */
/**
 * 2.2 adds the `search` read method (#255): a new name in `READ_METHODS`, answered under
 * `runs.read`. A 2.1 client never calls it; a 2.2 client asks `hello.methods` before it does.
 *
 * 2.2 also carries `hello.deployment` (#879), unreleased alongside it: where a daemon run by
 * the managed server updater finds that updater, so the app can run it over SSH. An optional
 * field on an open object, like #873's in 2.1.
 *
 * 2.3 adds the operations view's reads (#340): optional `outcome`, `workflowId`,
 * `workflowVersion`, `createdFrom`, `createdTo`, `runIds` and `operations` on `runs.list`, optional
 * `operations` on `runs.get`, and the optional `operations` field they fill on
 * `RunSummaryView` (last sequence and activity, step counts, lease owner, and host and usage
 * facets that say `unavailable` rather than zero). Every one is optional and asked for: a
 * 2.2 daemon ignores the unknown params and answers the unfiltered page, so a 2.3 client
 * checks the daemon's version before it trusts a filter it sent.
 */
/**
 * 2.4 adds what a daemon delegating steps to another needs (#883): the `admissions.find` and
 * `admissions.fence` methods (a direct admission's receipt by idempotency key without claiming
 * it, and a claim that keeps any later admission under the key from admitting a run), and an
 * optional `contentHash` on `ArtifactView`. New method names in `hello.methods` and an
 * optional field: a 2.3 client never calls them and strips the field.
 */
/**
 * 2.5 adds recovery (#357): `runs.recovery` (a read), `runs.reviewEffect` (a control write) and
 * `runs.recover` (a checkpoint attempt through retry-safe admission, receipts through
 * `admissions.get`/`admissions.reconcile`), plus optional `checkpoint` on `RunSummaryView` and
 * `reusedFrom`, `reusedChildren` and `effectReview` on `StepView`. New method names and optional
 * fields: a 2.4 client never calls them and strips the fields.
 *
 * Events are the exception a closed union makes: `step.effect.reviewed` is a type a 2.0-2.4
 * client cannot parse. A client now says which protocol it reads events in (optional
 * `protocol` on `runs.events` and `subscribe`), and a daemon withholds later types
 * (`EVENT_TYPES_SINCE`) from any client that does not, keeping cursors. `operator.admission`
 * and `operator.reconcileAdmission` refuse a checkpoint receipt; it stays on `admissions.*`.
 * `admissions.reconcile` takes an optional `kind` (`run.recover`) and refuses any other kind
 * before it reconciles; a 2.4 daemon rejects the unknown field, so it fails closed.
 *
 * 2.6 (#883) adds an optional `origin` ({ workspaceId, runId, stepRunId? }, canonical ids
 * only) to `runs.admit`: the parent workspace, run and step a delegated run was started for.
 * The daemon records it on the run (`origin` on `RunSummaryView`; left off the public
 * projection if a secret touched it). The audit log leaves it out. It is the
 * admitting principal's statement, never authority. `runs.admit` params are strict, so a
 * daemon that takes the field says so in `hello.admitFields` (also new), and a caller sends
 * it only to a daemon that lists it there, never on the strength of the minor alone.
 */
/**
 * 2.6 also adds secret reference metadata (#336): `secrets.list` and `secrets.check`, two reads
 * under the new `secrets.read` permission that never return a value. New method names in
 * `hello.methods`: a 2.5 client never calls them.
 */
/**
 * 2.7 (#883) adds an optional `gitRef` (a fully qualified branch or tag) to `runs.admit`, listed in
 * `hello.admitFields` as `gitRef`: the daemon's workspace checks it before admitting
 * (`NOT_SUPPORTED` with `details.gitRef` when it cannot) and fetches it into the run's own
 * checkout, recorded as `workspace.rootProvisioning.ref`. A delegating daemon whose agent
 * names a ref sends it only to a daemon that lists the field, and refuses any other rather
 * than run without it.
 */
/**
 * 2.7 also adds an optional `store` on `hello` (#339): the metadata backend of the store the
 * daemon serves, whether the desktop app may ask its daemon to switch it to SQLite in place,
 * and how such a switch on this launch ended. An optional field: a 2.6 client strips it.
 */
/**
 * 2.8 (#340) adds history paging to `runs.list`: an optional `cursor` param and an optional
 * `nextCursor` on the result, a place in the list's order (creation time, then id) rather
 * than a count, so a page back through history is not shifted by runs created meanwhile.
 * A 2.7 daemon strips the unknown param and answers the first page again, so a client sends
 * it only to a 2.8 daemon and pages a 2.7 one by `offset`.
 *
 * 2.8 also (#702) adds standing-rule lifetimes and previews, all optional fields: `durationMs` on
 * `inputs.answer`'s `always`, `standing` on `OpenInputView` (the rule each "always" direction
 * would write, shown before anybody saves it) and `expiresAt` on `EffectivePermissionRule`.
 * A 2.7 daemon sends no `standing`, so the app offers only one-time answers there rather
 * than a save whose rule it cannot show; a 2.7 daemon would also drop `durationMs` and write
 * a rule with no end, which is the other reason the app does not offer it.
 */
/**
 * 2.9 (#183) adds dry runs: `workflowDrafts.dryRun` (simulate the caller's draft with fixtures;
 * `config.write` and `runs.start`) and `runs.dryRunReport` (a read), an optional `dryRun` on
 * `RunSummaryView`, and an optional `dryRuns` on `runs.list`. `runs.list` now leaves dry runs
 * out unless asked, so a 2.8 client never lists one as work; new method names, and a 2.8 client
 * strips the field.
 */
/**
 * 2.10 (#335) adds an optional `capabilities` on the `setWorkflow` draft operation: the
 * workflow-level capability scope, or `null` to remove it. Draft operations are strict, so a
 * 2.9 daemon refuses the field; the app offers the control only to a 2.10 daemon.
 */
/**
 * 2.11 (#363) adds optional `sensitiveVars` and `protectedValues` on `runs.admit` (launch vars
 * the daemon protects as if the workflow declared them `sensitive`, and values it redacts
 * wherever they appear), each listed in `hello.admitFields`, and an optional `redacted` on
 * `artifacts.get` (the size and digest of a body sent with the run's protected values
 * replaced). A 2.10 daemon refuses the strict admit fields, so a caller sends them only to one
 * whose hello lists them; a 2.10 client strips `redacted`.
 */
/**
 * 2.12 (#701) adds `permissions.saveJudgedRule`, the app's save method for a plain-language
 * rule: it appends a judged rule to the permission sidecar, which becomes version 4. A new
 * method name in `hello.methods`: a 2.11 client never calls it, and the app offers the save
 * only to a daemon that lists it. It also adds an optional `judged` list on each agent's
 * effective policy in `config.get`, the plain-language rules apart from the typed ones; an
 * older client ignores the key, and the app reads its absence as none listed. And it adds
 * `judge.status`, a read of where the judge's setup stands (config, grants, budget), offered
 * likewise only by a daemon that lists it. A permission ask may carry the judge's note in its
 * free `context` record, `context.judge` (`JudgeAskNoteSchema`); an older client ignores it.
 */
/**
 * 2.13 (#1206) adds `remotes.list` (a read under `config.read`) and `remotes.enroll` (a
 * `config.write` mutation): enrollment of a delegation remote by the daemon that owns the
 * workspace, which is the route a workspace the desktop app set up in first-run admits. New
 * method names in `hello.methods`: a 2.12 client never calls them, and the app offers its Remote
 * daemons section only to a daemon that lists them.
 */
/**
 * 2.14 (#365) adds optional `startedBy` and `cancelledBy` on `RunSummaryView`: the verified
 * principal that started or cancelled a run, from its log. Optional fields a 2.13 client strips.
 * The log's `human.answered.actor` (seen through `runs.events`) likewise names who answered;
 * from 2.14 every public `actor` in the log is a principal id only, with no credential id.
 */
/**
 * 2.15 (#1397) adds project memory's methods (`memory.list`, `memory.get` under `memory.read`;
 * `memory.add`, `memory.supersede`, `memory.pin`, `memory.unpin`, `memory.forget` under
 * `memory.write`) and the `memory.changed` notification. All behind the flag (experimental since #1814)
 * `project-memory`: with it off a daemon lists none of them and answers them as unknown methods,
 * so a 2.14 client sees nothing new, and a 2.15 client offers memory only to a daemon whose
 * `hello.methods` lists them. A 2.14 client drops `memory.changed` as a method it does not know.
 */
/**
 * 2.16 (#1401) adds the `agent.memory.marked` event: a mark an agent left on the record with
 * Orrery's `memory_mark` tool (experimental flag `project-memory`). Withheld from a client that reads
 * events in 2.15 or earlier (`EVENT_TYPES_SINCE`), keeping cursors.
 */
/**
 * 2.17 (#1403) adds `memory.digest` (`memory.read`) and `memory.accept`, `memory.reject`,
 * `memory.undo` (`memory.write`): admission's digest and a person's answers to proposals. Behind
 * `project-memory` like the 2.15 methods: listed in `hello.methods` only with the flag on.
 */
/**
 * 2.18 (#1229) adds `remotes.binding` (a read under `config.read`): one remote as the operator
 * reviews it, with a sha256 binding over its `remotes[]` entry, resolved credential file and
 * credential id, enrollment record and pinned keys. `remotes.enroll` takes an optional `expect`
 * with that binding and refuses a mismatch (`DELEGATION_REFUSED`, reason `remote-changed`) before
 * any credential is read, saved or issued and before any tunnel opens. A 2.17 client never calls
 * the new method, and the app sends `expect` only to a daemon whose `hello.methods` lists
 * `remotes.binding`.
 */
/**
 * 2.19 (#1237) adds remote pools to `agents.list`, behind the experimental flag `tailnet-hosts`:
 * an optional `pools` (each pool's members, whether each is draining, and the session cap this
 * daemon has learned for it) and an optional `sessionSlots.inUse.remotes` (slots held per
 * remote). Optional fields on non-strict objects, sent only with the flag on and only to a caller
 * that also holds `config.read` (they are configuration and this daemon's load): a 2.18 client
 * strips them, and the app shows pools only from a daemon that sends them.
 */
/**
 * 2.20 (#1404 part 2) adds optional `suggestions` and `suggestionsUnknown` to the
 * `memory.digest` result (fields a 2.19 client strips) and `memory.declinePin` (`memory.write`).
 * Behind `project-memory` like the 2.15 methods: listed in `hello.methods` only with the flag on,
 * and the app offers declining only to a daemon that lists it.
 */
/**
 * 2.21 (#1229) adds `remotes.tailnetBinding` (a read under `config.read`, listed only with the
 * experimental flag `tailnet-hosts`): `remotes.binding`'s answer plus the tailnet node a remote is
 * bound to (`remotes[].tailnet`), so the app reads advertised host keys for that node, never for
 * the name in `destination`. A daemon that can bind remotes refuses a bound one through
 * `remotes.binding` and through `remotes.enroll` without `expect` (`DELEGATION_REFUSED`, reason
 * `tailnet-bound`), so a 2.20 client cannot enroll a remote whose binding it cannot see; an
 * unbound remote is unchanged. A 2.20 daemon answers the new method as unknown, and the app then
 * reads `remotes.binding` (such a daemon has no bound remotes).
 */
/**
 * Numbering between main and the held config UI branch (Casey, 2026-12-02): main's additions
 * take 2.15 to 2.29 in merge order, and the config branch's own additions take a block from 2.30
 * until that branch lands on main for 0.9.0. A minor still says everything below it is present
 * once the branch has merged; before then only the branch's own builds carry 2.30 and up.
 */
/**
 * 2.30 (#1373) adds `workflowDrafts.create` (a `config.write` mutation: a draft of a workflow
 * that does not exist yet, which publish creates) and `workflowDrafts.listNew` (a read: where a
 * new workflow goes and the drafts never published), and an optional `created` on
 * `WorkflowDraftView`. New method names in `hello.methods`: a client before 2.30 never calls them, and
 * the app offers New workflow only to a daemon that lists them; a client before 2.30 strips `created`.
 */
/**
 * 2.31 (#1377) adds `{ kind: "starter", starterId, text, templates }` to `workflowDrafts.create`'s
 * `from`: one of the app's standard workflows, sent with the prompt templates it uses, which
 * publish writes beside it without overwriting any already there; and optional `templates` and
 * `templatePattern` on `WorkflowDraftView.created`. A 2.30 daemon refuses the new `from`, so
 * the app offers starters only to a 2.31 daemon; a 2.30 client strips the fields.
 */
/**
 * 2.32 (#1380) adds an optional `simulatedPrompts` on the `workflowDrafts.dryRun` result: the
 * prompt each agent step visit would have sent, as the live turn composes it, bounded, and
 * returned to that caller only (never persisted, so `runs.dryRunReport` has no such field). An
 * optional field joining an existing result: a 2.31 client strips it.
 */
/**
 * 2.33 (#1379) adds `templates.create` (a `config.write` command: a new prompt template, held
 * pending until `templates.save` creates its file exclusively) and optional `createTarget` and
 * `createRefused` on the template catalog. A new method name in `hello.methods`: a 2.32 client
 * never calls it, and the app offers New template only to a daemon that lists it; a 2.32 client
 * strips the fields.
 */
/**
 * 2.34 (#1369) adds optional `name`, `kind`, `command` and `defaultModel` to `AgentView`, so an
 * agent card can say what the agent is. `command` is the configured executable only; no
 * argument or environment value joins the view. Optional fields joining an existing view: a
 * 2.33 client strips them, and a 2.34 client shows the id alone when an older daemon sends none.
 */
/**
 * 2.35 (#1367) adds an optional `presentation` on each node of `config.get`'s `formSchema`: a
 * key's label, tier, group and help (`CONFIG_PRESENTATION`), so no client keeps its own table.
 * And `flatSchema` on `ConfigGetParams`: `false` leaves the flat `schema` out of the result,
 * which only a client older than the form schema reads. Additions by this file's rule: a 2.34
 * client strips `presentation` and never sends `flatSchema`, so it gets `schema` as before; a
 * 2.34 daemon ignores `flatSchema` and sends both. `schema` becomes optional in the result type
 * for that reason, and the flat describer stays in the daemon until the next major.
 */
/**
 * 2.36 (#1370) adds `agents.detect` (a read under `agents.read`): which agent commands resolve
 * on the daemon's own machine, by looking, never by running one. A new method name in
 * `hello.methods`: a 2.35 client never calls it, and the app asks it only of a daemon that
 * lists it, falling back to its own computer's look-up otherwise.
 */
/**
 * 2.37 (#1378) adds `templates.delete` (a `config.write` command): delete a saved prompt
 * template that no step or template uses, refused with the uses named otherwise. It follows
 * 2.36 (#1370, `agents.detect`). A new method name in `hello.methods`: an older client never
 * calls it, and the app offers Delete only to a daemon that lists it.
 */
/**
 * 2.38 (#1376) widens the draft operation `setWorkflow` with `vars`, `inputs` and
 * `inputSchema`, so the workflow editor can build what Launch work asks for, and adds an
 * optional `customNodeTypes` to `WorkflowDraftView`: the `custom:*` types the active
 * configuration has an executor for. It follows 2.37 (#1378, `templates.delete`) in the
 * config branch's 2.30+ series. Additions by this file's rule: an older daemon refuses the
 * new keys (the operation is strict), so the app sends them only to a 2.38 daemon, and an
 * older client strips the new view field.
 */
/**
 * 2.39 (#1378) adds `workflowDrafts.deleteWorkflow` (a `config.write` command): delete a
 * published workflow that no setting or other workflow refers to and nobody has a draft of,
 * then activate a generation without it. It follows 2.38 (#1376, launch inputs). A new method
 * name in `hello.methods`: an older client never calls it.
 */
/**
 * 2.40 (#1378) adds `workflowDrafts.renameWorkflow` (a `config.write` command): rename a
 * published workflow's id and rewrite every reference to it, the program settings and other
 * workflows' steps, in one reviewed change and one generation. A new method name in
 * `hello.methods`: an older client never calls it.
 */
/**
 * 2.41 (#1606) adds `templates.rename` (a `config.write` command): rename a saved prompt
 * template's id and rewrite every use of it, the steps that select it and the partial includes
 * of it, in one reviewed change and one generation. A new method name in `hello.methods`: an
 * older client never calls it.
 */
/**
 * 2.61 (#1146, #1184, held feature/claude-agent-sdk, protocol block 2.60+) adds the judge's
 * `networkHosts` class: `networkHosts` joins `JUDGE_KINDS` in `judge.status`'s grant rows, and
 * `network` joins the kinds a judge's ask note and a permission event's judge record may carry.
 * New values in existing fields, sent only when the owner turns the class on; nothing sent before
 * is sent differently, and the app that reads them ships with the daemon (ADR 0008).
 */
/**
 * 2.63 (#1139, held branch feature/claude-agent-sdk, whose block starts at 2.60) adds
 * `runs.restoreFiles`, a control method that restores the files Claude's edit tools changed in
 * an interrupted step to its file checkpoint, and three events: `agent.file.observed`,
 * `step.files.restore.started` and `step.files.restored`, which a 2.62 or older reader is not
 * sent (`EVENT_TYPES_SINCE`). It also adds an optional `fileCheckpoint` on `agent.turn.started`
 * and optional `fileCheckpoint` and `filesRestore` on a recovery step, which an older client
 * strips. A new method name in `hello.methods`: the app offers the restore only to a daemon
 * that lists it.
 */
/**
 * 2.64 (#1151, #1152, held feature/claude-agent-sdk, protocol block 2.60+; 2.62 and 2.63 are
 * other threads') adds the judge's advice kinds: `outsidePaths`, `plans`, `elicitations` and
 * `incomingPrompts` join `JUDGE_KINDS` in `judge.status`'s grant rows; `outsidePath`, `plan`,
 * `elicitation` and `prompt` join the kinds a judge's ask note and a permission event's judge
 * record may carry; an effective judged rule may carry `advice`; and a question's `context` may
 * carry the judge's note (`context.judge`) on an MCP server's form. New values and optional
 * fields, sent only when the owner turns a kind on; the app that reads them ships with the
 * daemon (ADR 0008).
 */
/**
 * 2.66 (#1140, held feature/claude-agent-sdk, protocol block 2.60+; 2.65 is another thread's)
 * adds an optional `forkedFrom` on a step view (`runs.get`): the earlier step run whose agent
 * session this attempt's session forked, and which end of it. An optional field an older client
 * strips; the app that reads it ships with the daemon (ADR 0008).
 */
/**
 * 2.67 (#1144, the Claude SDK branch's block) gave Claude Agent SDK sessions the live session
 * methods `runs.liveSession` and `runs.controlSession`, with the Claude control kinds
 * `permission-mode` and `mcp-enabled`. On main the methods and `agent.session.controlled` arrived
 * at 2.70 (below), so a client of 2.70 or later reads them; the Claude kinds are new values an
 * older app shows as data it does not act on.
 */
/**
 * 2.70 (#1181, held branch `feature/codex-app-server`, which numbers its changes from 2.70 so
 * they never collide with main's, the config branch's or the Claude SDK branch's; they move
 * above main's when the branch merges) adds `runs.liveSession` (a read) and
 * `runs.controlSession` (a mutation): live controls and diagnostics of a running agent session
 * (`live-sessions.ts`), the same methods #1144 adds at 2.60 on the Claude SDK branch. New method
 * names in `hello.methods`. It also adds the `agent.session.controlled` event, withheld from a
 * client reading events in 2.69 or earlier (`EVENT_TYPES_SINCE`), keeping cursors.
 */
/**
 * 2.72 (#1184, the Codex branch's reserved block) adds the experimental `networkHosts` judge kind: a
 * `networkHosts` row in `judge.status` grants, `network` as a judge ask note's and permission event's
 * `kind`, and an optional `network` on an effective judged rule in `config.get`. A 2.14 client strips the
 * rule field and reads an unknown grant row or note kind as data it does not show.
 */
/**
 * 2.73 (#1179, from the 2.70-2.89 block reserved for the held feature/codex-app-server branch,
 * renumbered above main when it merges) adds an optional `usageLimits` on `AgentView`: the usage
 * windows of the login an agent runs on, as its last session reported them. An optional field
 * a 2.14 client strips; the app shows the limits only when the key is present.
 */
/**
 * 2.74 (#1187, the Codex branch's reserved block) adds the experimental advice judge kinds `outsidePaths`,
 * `plans`, `elicitations` and `incomingPrompts`, the same additions the Claude SDK branch makes for #1151 and
 * #1152: their rows in `judge.status` grants, `outsidePath`, `plan`, `elicitation` and `prompt` as a judge ask
 * note's and permission event's `kind`, and an optional `advice` on an effective judged rule in `config.get`. A
 * 2.14 client strips the rule field and reads an unknown grant row or note kind as data it does not show.
 */
/**
 * 2.75 (#1382) marks the 0.9 configuration branch landing on main. Its block (2.30-2.41 above:
 * workflow and prompt template create, rename and delete, starters, launch inputs and variables
 * on `setWorkflow`, settings presentation, agent card fields, dry-run prompts, `allOperations`)
 * was numbered on a held branch, while main went on to 2.74 without it. So a daemon at 2.42-2.74
 * is main from before the landing and has none of the block, and a client gating a block feature
 * on its version asks for 2.75: the starters and launch-input gates do (Cal on #1711). Features
 * the block marks by a field's presence (`allOperations`, `presentation`, agent card fields, the
 * dry-run prompt) need no gate. No message changes in 2.75 itself.
 */
/**
 * 2.76 is the rename to Orrery (0.9). `hello` and `operator.discover` add `orreryVersion`, the
 * daemon's release under the product's new name, and keep sending it under the name before the
 * rename (legacy-wire.ts); readers take either, so a 2.75 peer still finds the field it requires.
 * The daemon also selects the socket subprotocol and reads the bearer prefix under their names
 * from before the rename. Additions by this file's rule; nothing sent before stops being sent.
 * Dropping the old names is a major, so they stay until the next one.
 */
/**
 * 2.77 adds the error code `RETRY_EXPIRED` (#399): an idempotency key whose claim an operator
 * compacted to a tombstone. Replaying the key, or reading or reconciling the claim by
 * `operationId`, answers it with `details: { operationId, admissionId?, runId?, requestId? }`;
 * nothing new is admitted. A different command under the key is still `RETRY_CONFLICT`. Only a
 * store an operator compacted ever sends it, so a 2.76 peer sees it only from such a store.
 */
/**
 * 2.78 (#1852, the first of the 2.78-2.82 block reserved for feedback triggers, landing after 2.83
 * was numbered) adds the optional `runs.admit` field `expectedGitRefObject`, listed in
 * `hello.admitFields`: the object a named `gitRef` must name, or the admission ends with the
 * final refusal `GIT_REF_MOVED` it already sends for a ref that moved before creation. An
 * addition by this file's rule. A daemon without it (2.77, or a 2.83 from before it landed)
 * refuses the field (the params are strict) rather than admitting without the check, so a client
 * asks `admitFields`, never the minor, before sending it. Nothing sent before is sent differently.
 */
/**
 * 2.79 (#1852, the second of the 2.78-2.82 block reserved for feedback triggers, landing after
 * 2.83 was numbered) adds the feedback-trigger reads, behind the experimental flag
 * `feedback-triggers`: `triggers.list` and `triggers.get` under the new permission
 * `triggers.read`, and the `triggers.changed` notification. A second new permission,
 * `triggers.manage`, is minted for the trigger mutations that follow; nothing answers under it
 * yet. Both are stored in a credential's separate `triggerPermissions`, as `memoryPermissions`
 * are, so a release from before them reads the file and grants neither. The methods are listed
 * in `hello.methods` only with the flag on and the trigger stores wired, so an older client (2.78,
 * or a 2.83 from before this landed) sees nothing new and drops `triggers.changed` as a method it
 * does not know, and a client finds them by `hello.methods`, never by the minor.
 */
/**
 * 2.80 (#1852, the third of the 2.78-2.82 block reserved for feedback triggers, landing after 2.83
 * was numbered) adds the intake journal's reads, behind `feedback-triggers` like 2.79's:
 * `intake.list` (one binding's observations, paged by `observationSeq`, envelopes only) and
 * `intake.get` (one observation; its feedback text only with `payload: true` and `artifacts.read`
 * as well), both under `triggers.read`. Listed in `hello.methods` only with the flag on and the
 * journal wired; a client finds them there, never by the minor.
 */
/**
 * 2.81 (#1852, the fourth of the 2.78-2.82 block reserved for feedback triggers, landing after
 * 2.83 was numbered) adds `triggers.setEnabled` under `triggers.manage`, behind
 * `feedback-triggers`: pause a binding (optionally cancelling the runs its lanes held when it was
 * paused) or resume it, at the binding revision the caller read; absent on `--read-only`; a client
 * finds it in `hello.methods`, never by the minor.
 * And the optional `trigger` on `RunSummaryView` (binding, repository, pull request and batch ids)
 * for a run a trigger admitted, sent only with the flag on: an older client strips it.
 */
/**
 * 2.83 (#1880, the coordinator agent's first minor; tracking #1875) adds the coordinator's thread
 * methods: `coordinator.threads.list`, `coordinator.threads.get` and `coordinator.tools.list`
 * (reads), and `coordinator.threads.open`, `coordinator.threads.close`, `coordinator.send`,
 * `coordinator.cancelTurn`, `coordinator.stop` and `coordinator.tools.call`, all under the new
 * `coordinator.use` grant; and the `coordinator.changed` and `coordinator.update` notifications.
 * All behind the incubating flag `coordinator`: with it off a daemon lists none of them and answers
 * them as unknown methods, so an older client sees nothing new, and a client offers the coordinator
 * only to a daemon whose `hello.methods` lists them. An older client drops the two notifications as
 * methods it does not know. 2.78-2.82 were reserved for another workstream (feedback triggers)
 * and land after it (2.78-2.81 above; 2.82 still reserved), so a daemon at 2.83 does not by that
 * alone have them.
 */
/**
 * 2.84 (#1882, the coordinator workstream #1875) adds the operator reads a coordinator needs,
 * all behind the incubating `coordinator` flag: an optional `status` filter on the `operator.page` runs collection; the
 * inputs collection without `runId`, across every run the caller can see; the collections
 * `agents`, `plans`, `planItems` and `schedule` with their `planId` and `itemId` filters; and
 * optional fields on `OperatorRow` for their rows. With the flag off a daemon refuses all of it,
 * as a 2.83 daemon does, and lists none of the collections in discovery. No method is added:
 * the new operator tools (`list_daemons`, `get_workflow_draft`, `get_dry_run_report`) call
 * methods that exist. A 2.83 client strips the row fields and never sends the filters.
 */
/**
 * 2.85 (#1885, the coordinator workstream #1875) adds the action gate, behind the incubating
 * `coordinator` flag: `coordinator.actions.list` (a read) and `coordinator.actions.decide` (absent on
 * `--read-only`), both under `coordinator.use`, deciding also needing the permission of the method
 * the action calls. A coordinator tool that changes anything now answers `waiting` with an
 * `actionId`. The optional `via: { coordinator, action }` on the verified actor of run events and on
 * `RunSummaryView.startedBy` and `cancelledBy` names the thread and action a call was made for; an
 * older client strips it. The optional `idempotencyKey` on an action view, likewise. With the flag
 * off a daemon lists neither method and answers them as unknown methods; a client finds them in
 * `hello.methods`, never by the minor.
 */
/**
 * 2.86 (#1887, the coordinator workstream #1875) adds the operator's live session methods, behind
 * the incubating `coordinator` flag and absent on `--read-only`: `operator.liveSession` (a read,
 * with `absent` saying why a step has no session here) and `operator.controlSession` (a message as
 * a `steer`, or a `model`, `effort` or `stop-task` setting; never `permission-mode` or the MCP
 * kinds), over `runs.liveSession` and `runs.controlSession`; an optional `delivery` on the
 * `runs.controlSession` result for a steer (`steered`, `next-prompt`, `not-deliverable` or
 * `unknown`); and an optional `route` on `agent.session.controlled`. Additions by this file's rule:
 * an older client never calls the methods, strips `delivery` and `route`, and finds the methods in
 * `hello.methods`, never by the minor. 2.85 is the action gate (#1885).
 */
/**
 * 2.87 (#1893, the coordinator workstream #1875) adds the coordinator's run tools and the
 * coordinator admit field, behind the incubating `coordinator` flag. `start_workflow`,
 * `submit_request`, `cancel_run`, `continue_run`, the reconcile tools and the new coordinator-only
 * `resume_run` (over `runs.resume`, which exists) reach the daemon only as approved actions, made as
 * the approver. A run admitted through the coordinator records `coordinator: { workspaceId, threadId,
 * actionId, attribution }` on `run.created` and on `RunSummaryView.coordinator`. The daemon derives
 * it (`verified`) from its own coordinator's guard-bound `via`; the public `operator.admitRun` and
 * `operator.submitRequest` commands, and the MCP tools over them, take no such field. `runs.admit`
 * takes an optional caller statement `coordinator: { workspaceId, threadId, actionId }`: a daemon that
 * takes it lists `coordinator` in `hello.admitFields` (only with the flag on), and a caller sends it
 * only to a daemon that lists it, never by the minor; with the flag off a daemon refuses it. It is a
 * record, never authority: under `via` it must match the thread and action executed for, no other
 * caller may name this daemon's workspace in it, and any other caller's statement is recorded
 * `caller-reported`. A caller never sends the `attribution`. An older client strips the view
 * field. 2.86 is the operator's live session methods (#1887).
 */
/**
 * 2.88 (#1894, the coordinator workstream #1875) adds mandates, behind the incubating `coordinator`
 * flag: `coordinator.mandates.list` (a read) and `coordinator.mandates.revoke` (absent on
 * `--read-only`), both under `coordinator.use`; the coordinator-only `request_mandate` tool, always
 * an ordinary action card (`kind: "mandate"` on the action view), whose approval may carry `narrow`
 * (`not-narrower` when it would widen); the optional `mandates` on a thread summary (the active
 * ones, with what is left); the optional `mandateId` on a tool call's answer; and the optional
 * `mandate` on `via` (verified actor, run views, audit), naming the mandate that decided an action.
 * A mandate is the approver's bounded standing approval: named tools and exact targets, a most
 * actions and an expiry within `coordinator.mandates`. Each covered call is checked again at
 * execution against the approver's credential as it stands and the mandate as it stands, and
 * anything uncovered, expired, used up, revoked or no longer authorised is an ordinary card. It never
 * covers publishing, an answer (a permission ask least of all), a revision, a continuation, a draft
 * or a linked daemon. Additions by this file's rule: an older client never calls the methods and
 * strips the fields, and finds the methods in `hello.methods`, never by the minor. 2.87 is the run
 * tools and admit field (#1893); 2.90 (app relay) lands in another PR.
 */
/**
 * 2.89 (#1898, the coordinator workstream #1875; one of the coordinator's 2.89-2.91, landing after
 * the dashboard block 2.92-2.99 was numbered) adds linked daemons, behind the incubating
 * `coordinator` flag: `coordinator.daemons.list` (a read under `coordinator.use`), the daemons this
 * daemon's coordinator can reach (`here`, then each `coordinator.linkedDaemons` id, a `remotes[]`
 * entry enrolled for the coordinator) with link, reachability, when last heard, protocol, credential
 * expiry and the coordinator tools each offers; and `coordinator` as a purpose of 2.95's enrollment
 * purposes (remotes.ts): `purpose: "coordinator"` on `remotes.enroll` (always issued by the remote
 * over the pinned ssh from the `coordinator` preset, proven read-only before it is saved, expiring 90
 * days from issue unless `expiresAt` says otherwise; a pasted `credential` is refused; delegation's
 * record is not touched) and `purposes.coordinator` on `remotes.list` rows. The method is in
 * `hello.methods` only with the flag on, and a row carries `purposes.coordinator` only with it on.
 * A daemon without it (2.88, or a 2.92-2.99 from before it landed) lists no such method and refuses
 * the purpose name (the params are strict and the purpose a closed enum), so a client finds the
 * method in `hello.methods` and sends the purpose only for a row whose `purposes` carries
 * `coordinator`, never by the minor. The outside MCP `list_daemons` tool is unchanged. 2.88 is the
 * coordinator's mandates (#1894).
 */
/**
 * 2.90 (#1903, the coordinator workstream #1875; the app relay, landing after 2.106 like 2.89, so
 * below main's version) adds the app relay to the bundled daemon, behind the incubating
 * `coordinator` flag (coordinator-relay.ts): `coordinator.relay.offer` and `coordinator.relay.result`,
 * both under `coordinator.use` and both the socket's own (refused `NOT_SUPPORTED` over `/rpc`, like
 * `subscribe`), and the `coordinator.relay.call` notification, which joins `NOTIFICATION_METHODS` but
 * is sent only on the connection that offered the relay, never on a subscription. An offer makes the
 * app's connection a linked daemon (`link: "relay"`, id `app-<twelve hex digits of the bundled
 * workspace id>`) usable only by the offering person's coordinator threads, for as long as the
 * connection lasts or until it is withdrawn; it carries only `COORDINATOR_RELAY_METHODS` (the
 * handshake and the read methods behind the coordinator's read tools), and each relayed session must
 * find, through it, the offered store and exactly the `coordinator` preset's reads for
 * `coordinator-<this workspace id>`, so the app carries only such a credential. No listener is added.
 * A daemon without it (2.89 and before, any 2.92-2.106 from before it landed, or the flag off) lists
 * none of the methods; a client finds them in `hello.methods`, never by the minor, and an earlier
 * client's `parseNotification` drops the notification as a method it does not know. The app's side
 * (#1903 part 2, in the same minor since neither part has landed) adds two things. A start request,
 * `coordinator.relay.start`, as a second shape of the `coordinator.relay.call` notification: after the
 * person approved a routed `start_workflow` in the coordinator's thread, the coordinator's daemon asks
 * the app, which asks the person in the app and, only if they approve, admits the run on its bundled
 * daemon with the app's own credential (`runs.admit`, under a key derived from the relay and the
 * action, stating the coordinator workspace, thread and action as `caller-reported`), and answers
 * `started`, `denied`, `expired`, `refused` or `unknown` (`CoordinatorRelayStartAnswerSchema`); the
 * relay's credential stays read-only and a mandate never covers it. And `coordinator.relay.credential`
 * on the bundled daemon (under `permissions.grant`, `config.write` and `coordinator.use`, absent on
 * `--read-only`, with the flag on): the app's own credential issues the relay's short-lived
 * `coordinator` preset credential for `coordinator-<the coordinator's workspace id>`, and revokes it.
 * Additions by this file's rule: a client finds the method in `hello.methods`, and an earlier app
 * never offers a relay. 2.89 is linked daemons (#1898).
 */
/**
 * 2.91 (#1895, the coordinator workstream #1875; the coordinator's watches minor, landing after 2.106
 * like 2.89 and 2.90, so below main's version) puts watches and `notify_user` notifications on the
 * coordinator thread view, behind the incubating `coordinator` flag: the optional `watches` (each
 * watch's run, conditions, state `armed`/`fired`/`withheld`/`expired`/`cancelled`/`ended`, times,
 * end reason and latest fires as the daemon classified them, never log text) and `notifications`
 * (the agent's title and body, inert, and an id-only link) on `coordinator.threads.get` and the
 * thread open and close answer with, whole and bounded beside every page; the optional `watching`
 * and `lastNotification` on a thread summary; and `coordinator.watches.cancel` (under
 * `coordinator.use`, absent on `--read-only`), the thread owner's cancel of one watch, journaled as
 * the owner's `watch.ended` with the new reason `cancelled`, which no agent or daemon writes. The
 * agent gains no tool and the public MCP tools are unchanged. Additions by this file's rule: an
 * older client strips the fields and never calls the method; a daemon without it (2.90 and before,
 * any 2.92-2.106 from before it landed, or the flag off) sends no such field and lists no such
 * method, so a client shows watches only where a thread view carries them and offers a cancel only
 * where `hello.methods` lists it, never by the minor. 2.90 is the app relay (#1903).
 *
 * Watches on linked daemons (#1900) add to 2.91's watch view, before any release carried it, two
 * optional fields: `daemon` (the linked daemon a watch's run is on, as the thread names it) and
 * `link` (`unreachable`, since when, and when the daemon was last heard, while its polls do not
 * reach it); and three end reasons, `unreachable` (state `ended`), `link-changed` and `relay-ended`
 * (state `withheld`). A cancel ends such a watch as it ends a local one, and its polls stop.
 */
/**
 * 2.92 to 2.99 are the daemon dashboard's block (#2002), behind the experimental `daemon-dashboard`
 * flag. It was numbered 2.150 to 2.158 on the held `feature/daemon-dashboard` branch and
 * renumbered when the branch landed on main (#2020): above the coordinator's block 2.83-2.90
 * (docs/adr/0014-coordinator-agent.md; 2.88 had landed, 2.89 and 2.90 were still reserved) and
 * the coordinator's watches minor 2.91 (assigned then; it landed later, above),
 * contiguous, and in the order its minors were recorded there: 2.150-2.154 became 2.92-2.96, 2.158 became 2.97, 2.155 and 2.156
 * (recorded after 2.158) became 2.98 and 2.99. No released daemon or app spoke the branch's
 * numbers, and the minor it held for a later write mode (2.157) was never used, so none is kept.
 * With the flag off, a 2.99 daemon sends and answers what a 2.88 daemon does, but for the version
 * it states. As with 2.78-2.82 below 2.83, the coordinator's 2.89, 2.90 and 2.91 may land after this
 * block (2.89, 2.90 and 2.91 above), so a daemon at 2.92 or above does not by that
 * alone have them: a client asks `hello.methods`.
 *
 * 2.92 (#2004) adds the dashboard's read contract (dashboard.ts) and its first two methods,
 * `dashboard.session` and `dashboard.overview`. A daemon answers them, and lists them in
 * `hello.methods`, only with the experimental `daemon-dashboard` flag on; with it off nothing on the
 * wire changes. Additions by this file's rule: a client that does not know the methods never calls
 * them, and a client gates on `hello.methods`, not on the minor.
 *
 * 2.93 (#2005) adds the dashboard's row reads: `dashboard.runs`, `dashboard.run`,
 * `dashboard.attention` and `dashboard.agents`, with their packets in dashboard.ts, and the
 * `RATE_LIMITED` refusal every `dashboard.*` method gives a caller past 120 reads a minute. On
 * the same terms as 2.92: answered and listed only with the `daemon-dashboard` flag on, and
 * additions a client that does not know them never meets. A client reads `hello.methods` for each.
 *
 * 2.94 (#2007) adds `dashboard.watch` and the `dashboard.invalidated` notification, which joins
 * `NOTIFICATION_METHODS`. A watching caller is told which collection to reread and nothing of
 * what it holds. On the same terms again: `dashboard.watch` is answered and listed only with the
 * `daemon-dashboard` flag on, and with it off no daemon sends the notification. An earlier
 * client's `parseNotification` drops it as a method it does not know, and no `subscribe` produces
 * it, so a client that never calls `dashboard.watch` never receives one.
 *
 * 2.95 (#2011) adds enrollment purposes to the remotes methods (remotes.ts): an optional
 * `purpose` (`delegation`, the default, or `dashboard`) and `expiresAt` on `remotes.enroll`, and
 * an optional `purposes` record on each `remotes.list` row with the enrollment state of every
 * purpose but delegation (credential id and expiry, never a token). No method is added.
 * `remotes.enroll` params are strict, so a daemon before 2.95 refuses a request that names a
 * purpose instead of enrolling it for delegation; a caller reads the minor (or a row's
 * `purposes`) before it sends one. Rows are strict too, so a client from before 2.95 could not
 * parse one that carries `purposes`: a daemon sends the key only with the incubating
 * `daemon-dashboard` flag on, and with it off every row is what it was at 2.94. That has to be
 * settled again before the flag is promoted. The same minor adds the workspace proof,
 * `POST /link/proof` (remotes.ts): an uncredentialed request a daemon answers with a keyed value
 * only the holder of one of its credentials can check, so that holder sends the credential only
 * to the workspace that issued it. Not a method, answered only with the flag on, and not found
 * on a daemon before 2.95 or with the flag off, which a hub treats as a member it cannot read.
 * The coordinator's enrollment (#1897) was then the CLI's alone; 2.89 (#1898, above, landing after
 * this block) makes `coordinator` one of these purposes.
 *
 * 2.96 (#2012) adds `dashboard.fleet` and its `fleet` packet (dashboard.ts, packet schema minor
 * 2): what a hub last read of each daemon it reads (`dashboard.members` in its configuration),
 * with how fresh that is and, when it is not, a fixed word saying why. Answered and listed in
 * `hello.methods` only by a daemon with the `daemon-dashboard` flag on that reads members, so a
 * standalone daemon, or any daemon with the flag off, lists nothing new; an earlier client never
 * calls it. The `daemon` parameter on the row reads and the `fleet` invalidation came in 2.97.
 *
 * 2.97 (#2012) finishes the hub's reads. `dashboard.runs`, `dashboard.run`, `dashboard.attention`
 * and `dashboard.agents` take an optional `daemon`: on a hub, the id of a member it reads, which
 * makes the hub ask that member for that one method, by its fixed name, and answer with the
 * member's own data under the caller's grants on the hub and a `member` beside it (packet schema
 * minor 3). The params are strict, so a daemon before 2.97 refuses a read that names `daemon`
 * instead of answering about itself; a client reads the minor before it sends one. A hub also
 * names `fleet` in `dashboard.watch`'s collections and sends `dashboard.invalidated` for it, with
 * `daemon`, when what that watcher sees of a member changes. Additions, dark behind the
 * `daemon-dashboard` flag like the rest of the block; no method is added.
 *
 * 2.98 (#2017) adds the owner's dashboard methods (dashboard-sessions.ts): `dashboard.status` and
 * `dashboard.sessions.list` under `config.read`, and `dashboard.sessions.revoke` under
 * `config.write` (absent on `--read-only`). A browser session cannot call them. Additions, dark
 * behind the `daemon-dashboard` flag like the rest of the block; a client gates on
 * `hello.methods`, as this block always asked, and never on the minor.
 *
 * 2.99 (#2018) adds approve-in-app sign-in (dashboard-signin.ts): `dashboard.signin.pending`
 * under `config.read`, `dashboard.signin.deny` under `config.write`, and `dashboard.signin.approve`
 * under `permissions.grant` and `config.write`, audited, with the browser's
 * `POST /dashboard/api/signin` and `POST /dashboard/api/signin/wait` routes. All of it only on a
 * daemon that writes (none on `--read-only`), and none of it a browser session's. Additions, dark
 * behind the `daemon-dashboard` flag; a client gates on `hello.methods`, never on the minor.
 */
/**
 * Numbering on the held mobile companion branch (`feature/mobile-companion`, #472 to #478): its
 * additions take 2.120 to 2.129, a block reserved so they never collide with main's or another
 * held branch's. Main has since passed the block, so the branch carries main's version and the
 * block's numbers below it, like the hooks and agent-UI blocks: a daemon at main's minor without
 * the branch has none of 2.120-2.125, and a client finds them by `hello.methods`, never the minor.
 */
/**
 * 2.120 (#472, held feature/mobile-companion, protocol block 2.120-2.129) adds device pairing,
 * inventory and revocation: `devices.pairBegin`, `devices.pairConfirm`, `devices.list`,
 * `devices.rename`, `devices.revoke` and `devices.setPolicy` under the new workspace permission
 * `devices.manage`, and `devices.pairClaim` and `devices.pairStatus` for a phone's single-use
 * pairing credential. `devices.pairStatus` delivers the device credential only against a `proof`:
 * the confirmed device key's signature over a nonce from its `confirmed` answer, the pairing,
 * the enrollment and the workspace. It also adds the error codes `DEVICE_PAIRING` and `DEVICE_NOT_FOUND`. All
 * behind the experimental flag `mobile-companion`: with it off a daemon registers none of the
 * methods, so a 2.77 client sees nothing new, and a client offers pairing only to a daemon whose
 * `hello.methods` lists them. A device credential is refused every other method, `hello`
 * included, with `AUTH_FORBIDDEN`.
 */
/**
 * 2.121 (#472, held feature/mobile-companion, protocol block 2.120-2.129) adds the mobile read
 * facade: `mobile.session`, `mobile.runs`, `mobile.run`, `mobile.attention` and
 * `mobile.artifact`, each answering one packet of the v1 mobile read contract (`mobile.ts`).
 * Only a device credential holding the mobile grant `mobile.read` may call them, within that
 * device's resource scope; every other credential is refused them with `AUTH_FORBIDDEN`, and a
 * device is still refused every method outside the mobile table. It also adds the error code
 * `MOBILE_UNAVAILABLE`, whose `details` is `{ retryable: true }`. All behind the experimental flag
 * `mobile-companion`: with it off a daemon registers none of the methods, so a 2.120 client
 * sees nothing new. `mobile.invalidated` is not sent until 2.122. It also adds the optional
 * `artifactBodies` (`none` | `allowlisted`) to `DevicePolicy`: artifact body text leaves for a
 * phone only for an enrollment its owner set to `allowlisted` with `devices.setPolicy`. Absent is
 * `none`, so every other device gets artifact metadata and no `artifact` capability.
 */
/**
 * 2.122 (#472, held feature/mobile-companion, protocol block 2.120-2.129) adds the device's feed,
 * credential renewal and rate limits. `mobile.watch {}`, over `/socket` only, starts the one
 * `mobile.invalidated` feed a connection has and answers `{ instanceId }`; the notification is
 * now sent, at most once per collection and run per second, and `mobile.session` lists the
 * `watch` capability. More changes at once than a feed holds for checking are dropped without
 * any frame, because none of them has passed the device's check yet; the only coarse signal is
 * one whole-collection invalidation past 256 admitted runs, never a run the check has not passed. `mobile.renew { proof? }` answers a challenge and then, against the
 * enrolled device key's signature over it, a new credential good for 30 more days; the old one
 * is revoked by the same step. Both need a device credential holding `mobile.read`. It also adds
 * the error code `MOBILE_RATE_LIMITED`, whose `details` is `{ retryable: true }`: one enrollment
 * gets 120 reads a minute, 20 of them artifact reads, and 6 renewals. An enrollment holds one
 * socket: a newer one closes the older with `4409`, and a feed whose device may no longer read
 * closes with `4403`. All behind the experimental flag `mobile-companion`: with it off a daemon
 * registers none of the methods, so a 2.121 client sees nothing new. A 2.121 phone that never
 * calls `mobile.watch` is sent no notification; it can now be answered `MOBILE_RATE_LIMITED`,
 * which its contract reads as a retryable failure only once it knows the code.
 */
/**
 * 2.123 (#475, held feature/mobile-companion, protocol block 2.120-2.129) adds mobile attention
 * alerts:
 * `mobile.pushRegister { token, environment, topic }` and `mobile.pushUnregister {}`, which a
 * device credential holding `mobile.read` calls to store or remove its push address and which
 * write nothing but that address; and `push` on each `devices.list` device: whether an address
 * is registered, when the push provider last accepted an alert, and the class of its last error.
 * Every alert is one of the two fixed `MobilePushPayloadSchema` templates (`mobile-push.ts`):
 * `ATTENTION_WAITING` with a count of one or more, or the count-free `ATTENTION_FAILED`. All
 * behind the experimental flag `mobile-companion`: with it off a daemon registers none of the
 * methods, so a 2.122 client sees nothing new, and a 2.122 desktop ignores `push`.
 */
/**
 * 2.124 (#476, held feature/mobile-companion, protocol block 2.120-2.129) adds the mobile command
 * surface: `mobile.catalog`, `mobile.commandPrepare`, `mobile.commandSubmit` and
 * `mobile.commandGet`, for a device credential holding `mobile.read` whose enrollment the owner
 * set to the new `commands` policy (`devices.setPolicy`, which may now store `commands`; a device
 * can never call it). Kinds `answer` (durable gates) and `cancel`, authorized by the device's own
 * credential and its scope alone; `launch` keeps its name and shape (and the policy its reserved
 * `launch` list, refused if non-empty) but is not served and is refused `not-available`;
 * `coordinator.ask` is reserved and refused. A submission is signed by the new optional
 * `confirmKey`, registered in `devices.pairClaim` and covered by its proof, over
 * `mobileCommandSigningMessage` and a server nonce, and routes through 2.125's keyed answer and
 * cancel, so a resubmission returns the original receipt.
 * It adds the error code `MOBILE_COMMAND_REFUSED` (`details` `{ retryable: false, reason }`),
 * `devices.list`'s `confirmKeyFingerprint`, and mobile packet schema minor 1: the session's
 * optional `policy` and the `commands` capability, while `mode` stays `read-only` so a minor 0
 * reader is unchanged. All behind the experimental flag `mobile-companion`, and registered only
 * where the shared keyed services run: otherwise none of the methods exist. Its number sits below
 * 2.125 because the two were built in parallel; this build is 2.125 and has both, and a 2.124
 * daemon (the command branch alone) never existed as a release, so a client offers commands only
 * to a daemon whose session lists the `commands` capability, never by minor alone.
 */
/**
 * 2.125 (#474, from the 2.120-2.129 block) hardens the shared answer and cancel commands. It is
 * not mobile-specific: the desktop and any coordinator use it. `operator.answer` and
 * `operator.cancel` take an optional `retry` (the admission retry key): a resubmit with the same
 * key and body answers the original receipt, a different body under it is `RETRY_CONFLICT`, and
 * the receipt gains optional `operationId`, `replayed`, `outcome` and `status`. A durable decision
 * may carry `presentationRevision`, which `inputs.list` (`OpenInputView`) and `operator.page`
 * input rows now send, and is refused with the new control code `INPUT_STALE` when the request
 * changed. `operator.commandStatus` (a read) looks a keyed command up by its key without
 * claiming or recovering it. Additions only: a client that sends no key is answered exactly as
 * before, an older client strips the new fields, and a 2.77 daemon refuses the unknown `retry`
 * and `presentationRevision` (strict params), so a client offers them only to a daemon that
 * lists `operator.commandStatus` in `hello.methods` (never in `capabilities`, #2376).
 */
/**
 * 2.100 (#377, held branch `feature/peer-collaboration`, which numbers its changes from the
 * reserved block 2.100-2.105 so they never collide with main's; main skipped the block, so they
 * keep these numbers on main, where they land after 2.106; incubating flag `peer-collaboration`)
 * adds peer collaboration's operator reads:
 * `peers.participants.list`, `peers.messages.list` and `peers.messages.get`, answered under
 * `runs.read` on the scope's root run and listed in `hello.methods` only while the flag is on;
 * the `peers.changed` notification, a scoped invalidation like `plan.changed` sent only to a
 * subscriber that can read the run; and the `agent.peer.delivered` step event, withheld from a
 * client reading events in 2.99 or earlier (`EVENT_TYPES_SINCE`), keeping cursors. New method
 * names, one notification a 2.77 client drops as unknown, one withheld event: additions.
 * The rest of the block: 2.101 cancel and the peer error codes, 2.102 the delegation bridge and
 * `peers.tool.call`, 2.103 peer steering, 2.104 the coordinator-agent thread, 2.105 spare.
 */
/**
 * 2.101 (#377, the same held block and flag) adds `peers.messages.cancel`: an operator cancels
 * every delivery of a message not yet received, under `runs.control` on the run and audited as a
 * mutation; receipt wins a race, and the answer is the message's metadata after the cancel. And it
 * makes peer collaboration's refusals part of the wire: `PEER_WIRE_ERROR_CODES` (peers.ts) is the
 * list a client branches on, each arriving as `error.code` with the message and details the
 * daemon raised. The codes already travelled as engine codes; naming them here is what a client
 * may rely on. A new method name and a documented list: additions.
 */
/**
 * 2.102 (#376, #1855, the same held block and flag) adds the delegation bridge and the stdio
 * shim's tool call. The bridge's remote end: `peers.bridge.participants`, `peers.bridge.mirror`,
 * `peers.bridge.closeMirror`, `peers.bridge.claim`, `peers.bridge.confirm`, `peers.bridge.release`,
 * `peers.bridge.send` and `peers.bridge.counterparts`, each under `runs.control` on the delegated
 * run (the parent daemon's enrolled principal admitted it) and answered only with the flag on, a
 * peer service and control, so a parent's `DaemonSession` can mirror participants both ways and
 * forward what waits for a mirror. The caller acts only as one of the bridge's registered mirrors
 * (any other participant is `PEER_NOT_FOUND`); `counterparts` lists forwarded copies' ids so a
 * restarted parent threads replies again. The
 * `collaboration` admit field (`hello.admitFields` lists it once a daemon registers from it, never
 * inferred from the minor):
 * `{ group, workspaceId, scopeId }` on `runs.admit` for a delegated step in a collaboration group,
 * so the remote registers the delegated run's agents into a scope of its own that the parent
 * bridges. The remote records it on the run's `run.created` and serves the bridge for a run only
 * from that record, to the workspace it names. And `peers.tool.call`, which is not on `/rpc` at all: it is taken only on
 * `SESSION_RPC_PATH` (`/session-rpc`) with a session capability token for the `peers` toolset
 * (`session-tools.ts`), beside `session.tools.list`; a principal credential there, or that token
 * anywhere else, is `AUTH_INVALID`. New method names and an admit field a client opts into by
 * `admitFields`: additions.
 */
/**
 * 2.103 (#1854, the same held block and flag) adds peer steering's operator entry point:
 * `peers.steer` (`{ runId, stepRunId, text }`), an operator's guidance into the running turn of one
 * step whose node opted in to steering (`collaboration.steer`), under `runs.control` on the run and
 * audited as a mutation. It goes through the engine's one live delivery (`LiveDelivery.deliver`
 * with an operator source), the same one peers' `steer` messages take, so the bounds and the audit
 * are shared; it never starts a second prompt. The answer is `steered`, `queued-for-checkpoint`
 * (the step's next prompt carries it) or `refused` with a code. Operator-initiated sends will set
 * the audit record's `via` once the coordinator thread adds it. A new method name: an addition.
 * 2.104 is the coordinator-agent thread's (principal participants, below); 2.105 is spare.
 */
/**
 * 2.104 (#1890, the same held block; incubating flags `peer-collaboration` and `coordinator`, so it
 * lands below main's version like 2.100-2.103) makes a daemon's coordinator thread a principal
 * participant in peer collaboration (peers.ts, `PEER_PRINCIPAL_METHODS`): `peers.join`,
 * `peers.send`, `peers.inbox` and `peers.ack`, each under the new `peers.participate` grant on a
 * run of the scope (`runs.control` beside it to join or send, `runs.read` to read or acknowledge),
 * answered only with both flags on and only for a call the daemon makes for a coordinator thread
 * (the participant is derived from the verified caller and that thread, never named); and
 * `principals` beside `participants` in `peers.participants.list`, so the rows a client parsed
 * before are unchanged. The coordinator reaches them through four coordinator-only tools of the
 * operator registry, never published over MCP: joining and sending are approved actions, made with
 * `via` and audited. New method names and an optional result field: additions. A client asks
 * `hello.methods`, never the minor.
 */
/**
 * 2.106 (#2018, the daemon dashboard's, assigned after its 2.92-2.99 block landed) adds the
 * `dashboard.signin.changed` notification (dashboard-signin.ts), which joins `NOTIFICATION_METHODS`:
 * the waiting approve-in-app sign-ins changed (one was made, approved, denied, voided or replaced,
 * or it ended), so a subscriber re-reads `dashboard.signin.pending` instead of asking it on a timer.
 * It carries no code, listener, address or count. Sent on store-wide subscriptions only, only to a
 * subscriber holding `config.read`, and only by a daemon that answers `dashboard.signin.pending`
 * (the `daemon-dashboard` flag on, token authentication, not `--read-only`); never on a browser
 * session's event stream. With the flag off nothing on the wire changes. An addition by this file's
 * rule: an earlier client's `parseNotification` drops it as a method it does not know.
 *
 * 2.100-2.105 are reserved for another workstream (peer collaboration) and land after this one,
 * as 2.78-2.82 did after 2.83, and the coordinator's 2.89-2.91 may land after it too; so a daemon
 * at 2.106 does not by that alone have them. A client asks `hello.methods`.
 */
/**
 * 2.130 (#1938, held branch `feature/hooks`, which numbers its changes from the reserved block
 * 2.130-2.139 so they never collide with main's; they move above main's when the branch lands;
 * incubating flag `hooks`) adds the hook reads `hooks.list` and `hooks.get`, answered under
 * `config.read` and listed in `hello.methods` only while the flag is on (with it off they are
 * `PROTOCOL_METHOD`), with `HookView` behind them (hooks.ts): ids, scope, source, events, matcher,
 * handler kind, trust state and the last delivery's outcome by fixed code, never a command, an
 * address or anything a hook wrote. Both are reads, so a `--read-only` daemon lists them too. It
 * also adds `hooks.changed`, a store-wide scoped invalidation like `memory.changed`, sent only to a
 * subscriber holding `config.read`; a 2.129 client drops it as a method it does not know. New
 * method names and one notification: additions.
 */
/**
 * 2.131 (#1938, the hooks branch's block) adds the run log's side: the `hook.ran` event (fixed
 * codes and ids only), withheld from a client reading events in 2.130 or earlier
 * (`EVENT_TYPES_SINCE`), keeping cursors; an optional `hooks` on `agent.permission`'s `rule` (the
 * hooks that made the decision stricter, by reference, id and `ask` or `deny`), which an older
 * client strips; and an optional `context.hook` on a permission ask (`HookAskNoteSchema`), in the
 * free `context` record an older client ignores. It also carries, on the same branch block, an
 * optional `hookContext` on `agent.turn.started` (#1940: the gate ids and byte counts of context
 * `prompt.pre` gates appended to the turn's prompt, never the text), which an older client strips;
 * a step's `HOOK_BLOCKED` error and a launch's `HOOK_REFUSED` refusal are strings in the existing
 * error fields, sent only with the flag on, and are declared with the rest of the hook error codes
 * in 2.132. The rest of the block: 2.132 `hooks.trust`,
 * `hooks.revoke` and the hook error codes, 2.133 `hooks.test`, 2.134 deliveries, 2.135 a `hook`
 * `via` (#1943, used), 2.136 the internal relay, 2.137-2.139 spare.
 */
/**
 * 2.132 (#1944, the hooks branch's block; incubating flag `hooks`) adds `hooks.trust` and
 * `hooks.revoke` under the owner-only `hooks.trust` permission: trust in two steps (without
 * `reviewed` the answer is the review and nothing is trusted; with it, exactly that or
 * `REVISION_STALE`), audited by reference and digests. It adds the error codes `HOOK_UNTRUSTED`,
 * `HOOK_REFUSED` and `HOOK_BLOCKED`, sent only by these methods and by hooks, which a 2.131 client
 * already reads as codes it does not know. `hooks.changed` is now also sent when trust changes
 * through the daemon. New method names and codes: additions.
 */
/**
 * 2.133 (#1944) adds `hooks.test` (`hooks.trust`): one run of a trusted hook against a fixture or
 * a recorded event through the delivery's own launch checks, runner and containment, its decision
 * reported from a verified end only and never applied; nothing is recorded. A new method: an
 * addition.
 */
/**
 * 2.134 (#1944) adds `hooks.deliveries.list` (`config.read`, a run's deliveries only to a caller
 * that may read the run) and `hooks.deliveries.retry` (`hooks.trust`): a `failed` delivery with an
 * attempt left goes back to `pending` under the same `deliveryId`. The acts of 2.132-2.134 are
 * absent from a `--read-only` daemon. New methods: additions. On the same branch block it also
 * carries an optional `held` on the `memory.digest` result (#1941: the proposals a
 * `memory.admitting` gate held, by gate id and fixed codes only), which an older client strips.
 */
/**
 * 2.135 (#1943, the hooks branch's block; incubating flag `hooks`) adds the `hook` variant of `via`:
 * `{ hook, delivery }` beside the verified actor (the principal that trusted the hook) of the events
 * an `orrery` hook's call writes, on `RunSummaryView.startedBy` and `cancelledBy`, and on the audit
 * record of the call (transport `hook`). A client from 2.85 to 2.134 parses `via` as the
 * coordinator's only, so a daemon leaves a hook's `via` out for a client reading in an older minor
 * (`actorForReader`, `HOOK_VIA_SINCE`), keeping the principal. It also adds `mcp` and `orrery` to
 * the handler kinds of `HookView.handler` and `hook.ran`'s `handler`, and the tool handlers' fixed
 * reason codes (`HOOK_TOOL_FAILURES`) as `reasonCode` values, which are strings already. Nothing in
 * `orrery serve` runs a hook yet, so none of it is sent by it. Additions.
 */
/**
 * 2.140 opens the block agent-designed UI numbers its minors in (2.140-2.149; #1963, ADR 0016),
 * behind the incubating flag `agent-ui`, numbered on the held branch `feature/agent-ui` and landed
 * on main after 2.160 (below) without renumbering, like the hooks block above. So a daemon at
 * 2.146-2.160 built before that landing has none of 2.140-2.145, and a client finds a feature by
 * its method in `hello.methods` (and a spec version by `ui.catalog`), never by the minor.
 *
 * 2.140 itself (#1965) adds view spec v1 with its component and data-source catalogs
 * (agent-ui-spec.ts, agent-ui-catalog.ts) and two reads, `ui.catalog` and `ui.views.validate`,
 * under the new permission `ui.read`. A daemon with the flag off lists neither, and an earlier
 * client never calls a method it does not know.
 */
/**
 * 2.141 (#1967) adds a person's own views, behind the same flag: `ui.views.list` and
 * `ui.views.get` under `ui.read`; `ui.views.save` under the new permission `ui.propose`; and
 * `ui.views.activate`, `ui.views.pin`, `ui.views.unpin`, `ui.views.rename` and `ui.views.delete`
 * under the new permission `ui.manage`, with the notification `ui.changed`. A view belongs to
 * the principal whose credential saved it; no params name an owner, an author or a route, and a
 * caller that holds `ui.propose` without `ui.manage` can add a draft or a revision and nothing
 * else. A 2.140 client calls none of the methods and drops the notification as a method it does
 * not know.
 *
 * 2.142 (#1968) adds `ui.data.query` under the new permission `ui.data.read`, the viewer's own
 * and separate from `ui.read`: the bindings of one stored revision of the caller's own view,
 * each read by the daemon as the caller through that source's own method, so a view shows what
 * its viewer may read and nothing a spec says can widen that. A credential that may read specs
 * and propose (`ui.read`, `ui.propose`) is refused the method. The answer's
 * shapes were declared in 2.140 (agent-ui-data.ts). New error code `UI_RATE_LIMITED`, a
 * retryable refusal past 60 calls a minute a principal. A 2.141 client never calls the method.
 *
 * 2.143 (#1972) adds a person's comments on a view: `ui.feedback.list` under `ui.read`, and
 * `ui.feedback.add` and `ui.feedback.resolve` under `ui.manage`, the person's own grant, so a
 * proposer reads comments and writes or resolves none. A comment is anchored to the
 * revision it was written on and optionally to one of its components by node id. Optional
 * `addresses` on `ui.views.save` (the open comments a new revision addresses) and on a revision
 * in `ui.views.get`, and optional `openFeedback` on a view summary. New refusal reasons
 * `feedback-missing` and `node-missing` under the existing code `UI_VIEW_INVALID`. A 2.142 client
 * calls none of the methods and strips the fields.
 *
 * 2.144 (#1973) lets an agent's tool surface propose a view. No new method and no new param on
 * a save: the shared operator tool registry (#1912) gains five tools over the existing `ui.*`
 * methods, and `propose_ui_view` is `ui.views.save` as any caller sends it, offered only to a
 * credential that may propose and not manage. Output only: an agent author's `via` now carries
 * the `route` the daemon verified (`credential`, or `coordinator` with the thread its own
 * gateway bound), and a view summary an optional `threadId` (the thread its newest gateway-saved
 * revision came from). One optional input: a `threadId` filter on `ui.views.list`. A 2.143
 * client sends no filter and strips the fields; a 2.143 daemon refuses the filter as a key it
 * does not know.
 *
 * 2.145 (#1976) is view spec 1.1, an addition inside the spec the `ui.*` methods already carry.
 * No method, param or permission is added. Four data sources (`runs.countByTime`,
 * `plan.dependencies`, `workflow.nodes`, `workflow.edges`) and three component kinds
 * (`timeline`, `workflow-graph`, `dependency-graph`) join the catalogs, each marked `since: 1`,
 * and `ui.catalog` answers spec version 1.1. A spec uses one only when it says `spec.minor` 1; a
 * spec that says 1.0 and names one is refused with `spec-version`. A 2.144 daemon refuses a spec
 * that says 1.1, as a writer refuses any version past its own, and a 2.144 reader draws a
 * placeholder for a 1.1 kind. A client learns what a daemon accepts from `ui.catalog`, never from
 * the minor.
 */
/**
 * 2.160 (#1866, the Docker images workstream #1857; incubating flag `docker-images`) adds the
 * `container` kind of `hello.deployment`: `{ kind: "container", image, digest? }`, the image
 * reference the operator pinned and its `sha256:` digest when they pinned one, reported by a
 * daemon in Orrery's server image (`ORRERY_DEPLOYMENT_KIND=container`). `deployment` becomes a
 * union on `kind`. A client from 2.2 to 2.159 parses `deployment.kind` as the literal `managed`,
 * so a container deployment would fail its whole `hello`: a daemon leaves it out for a client
 * answered in an older minor (`deploymentForReader`, `CONTAINER_DEPLOYMENT_SINCE`), which then
 * sees a daemon that says nothing about its installation, as before. A managed deployment is sent
 * as it was, still only to a caller holding `config.read`. Main jumps from 2.135 to 2.160 by the
 * coordinator's assignment, not by need: 2.136-2.139 stay with the hooks branch's block (2.136
 * the internal relay, 2.137-2.139 spare), and 2.140-2.159 were not used on main then (agent-ui's
 * 2.140-2.145, above, landed after), so a daemon at 2.160 does not by that alone have anything
 * numbered between. An addition.
 */
/**
 * 2.161 (#2260) adds an optional `includeModels` on `agents.ping` and an optional `models` on its
 * result: the ids and names the agent's session offers in its `category: "model"` select, read
 * from the same handshake before it closes. Sent only when `includeModels` is `true` and the
 * handshake completed, and empty when the agent offers none. Optional fields on non-strict
 * objects: a 2.160 daemon strips the param and answers without `models`, which a client reads as
 * "this daemon cannot list models", never as none offered; a 2.160 client never asks and strips
 * the field. No method or capability is added.
 */
/**
 * 2.162 (#1888, the coordinator workstream #1875; incubating flag `coordinator`) adds `guidance` to
 * the `agent.session.controlled` run-log event: `held` on a steer whose words the step's live
 * delivery keeps for its next prompt (a route with no native steer, such as ACP), then one later
 * event for the same approver (`actor`, with `via` when a coordinator action sent them): `sent`
 * when that prompt took them, `dropped` when the step let go of its session first. The coordinator
 * reads them to tell its agent how a `message_agent` answered `next-prompt` came out. Never the
 * words. 2.161 is assigned to another change (model discovery, #2260), so a daemon at 2.162 does not
 * by that alone have it; a client that does not know the field ignores it. An addition.
 */
/**
 * 2.163 (#2251, the hooks workstream #1950; incubating flag `hooks`) adds `context.hookNotes` to a
 * permission ask (`HookAskNotesSchema`): the note each `permission.request` hook answered
 * `continue` with, by hook reference and id, for the person to read on the ask's card. A hook's
 * own words, redacted of the run's secrets and bounded (500 characters, 8 notes). Its own key
 * beside `context.hook` (2.131), so a client that does not know it ignores it. 2.161 is assigned
 * to another change (#2260), so a daemon at 2.163 does not by that alone have it. An addition.
 */
/**
 * 2.164 (#1974, the agent-designed UI workstream #1963; flags `coordinator` and `agent-ui`) lets the
 * coordinator design and revise a view. A `propose_ui_view` action's arguments carry, beside the
 * agent's, the daemon's reading of the proposal under `proposed` (`CoordinatorProposedViewSchema`):
 * new or revision, the title, every data source bound with the permission its read needs, and how
 * many notes, components and addressed comments it has. The approval card draws that, never the
 * spec's rows. `get_ui_feedback` joins the operator tools over `ui.feedback.list`. A revision the
 * coordinator's gateway saves for an approved action, or one that action's approval covers, names
 * that action in `author.via.actionId` (the field `UiViewAuthorSchema` already reads) beside the
 * thread. An addition: a client that does not know the key draws the arguments as before.
 */
/**
 * 2.165 (#1820) adds an optional `usage` to the `operations` of a `runs.get` (`RunUsageViewSchema`):
 * what the run's agents reported spending, per currency, with how many of its sessions
 * that counts. `operations.facets.usage` stays `unavailable`, the one value an older client's schema
 * takes. 2.164 is assigned to another change (#1974), so a daemon at 2.165 does not by that alone
 * have it. An addition.
 */
/**
 * 2.166 (#2254, the peer collaboration 0.10 work; incubating flag `peer-collaboration`) makes
 * presence live and keeps the Messages tab's pages one list:
 *
 * - `peers.participants.list` reports presence from the daemon's own state (the run's lease, the
 *   session the step holds, a blocking `inbox_wait`) where every open participant read `unknown`.
 *   The values are the ones the schema always had.
 * - `peers.changed` is also sent when nothing was written and only an open participant's presence
 *   may read differently (a turn or a blocking wait began or ended, a step took or let go of its
 *   session), with the new optional `reason: "presence"`. The daemon coalesces them per scope (at
 *   most one each half second, always one after a burst). Its `mailboxSeq` is the scope's last
 *   sequence and may repeat an earlier frame's. Gated exactly like every `peers.changed`. A client
 *   that does not know `reason` re-reads everything, as it did; one that does may re-read only the
 *   participants. Any other `reason` value is a later minor's: re-read everything.
 * - `peers.messages.list`'s `nextCursor` names the last message the page handed out, by its place
 *   in the order (`createdAt`, then `messageId`), not a count of rows: a message written or
 *   changed ahead of it between two pages neither repeats one across them nor moves one past the
 *   reader. The cursor stays opaque; one from an older daemon is refused as `PEER_INVALID`.
 *
 * Additions: one optional field and a cursor a client never parsed. It lands after 2.168, so a
 * daemon at 2.168 or above does not by that alone have it: a client reads `reason` and treats the
 * cursor as opaque, never gating on the minor.
 */
/**
 * 2.168 (#1848, mobile companion; experimental flag `mobile-companion`) adds Firebase Cloud
 * Messaging as a second push provider: `mobile.pushRegister` also takes
 * `{ provider: "fcm", token, topic }` (a register without `provider` is APNs, as before), FCM
 * data messages carry `mobilePushFcmData`, and a device's push health in `devices.list` gains
 * optional `provider`, `acceptedBy` and `lastErrorReason` (`provider-not-configured` or
 * `provider-rejected-config`). 2.164-2.167 are assigned to other changes, so a daemon at 2.168
 * does not by that alone have them. An addition.
 */
/**
 * 2.169 (#701) adds a third shape to `judge.status`'s `config`: `state: "agent"`, for a plain-language
 * rule judge that is one of the configuration's own agents on its own sign-in, with its `route`,
 * `agent`, optional `model`, `routeOn` and `mayAllowReads`. It is sent only when the owner configures
 * such a judge; every other answer is unchanged. A client that does not know a `state` shows that it
 * could not read the judge's setup. An addition.
 */
/**
 * 2.170 (#701) adds an optional `platformUnsupported: true` to that `state: "agent"`: Orrery does not
 * start such an agent on the daemon's machine, whatever `routeOn` says. It is absent otherwise.
 * The answer's schema is strict, so the field is sent only to a client that asks with the new
 * optional `judge.status` parameter `protocol` at 2.170 or later; anyone else gets the 2.169 answer.
 * An older daemon refuses the parameter, so a client sends it only to a daemon at 2.170 or later.
 * An addition.
 */
/**
 * 2.171 (#476, mobile companion; experimental flag `mobile-companion`) adds `devices.setMode`
 * (`devices.manage`, owner only, never a device credential): it sets an enrollment's mode
 * (`read-only` or `commands`) alone and keeps the artifact-body grant the daemon holds, read in the
 * same registry transaction, so a client switching modes from a stale list neither restores a
 * grant the owner withdrew nor widens one. `devices.setPolicy` keeps its full-replacement
 * contract: a policy that does not name `artifactBodies` withdraws it. A client asks
 * `hello.methods` for `devices.setMode`, and on a daemon that does not list it refuses the toggle
 * rather than read the policy and write it back. An addition.
 */
/**
 * 2.172 (#476, mobile companion; experimental flag `mobile-companion`) adds phone gates: a workflow
 * `gate` marked `phone: continue-or-stop`, whose two options the daemon verifies from the graph (one
 * routes past the gate, the other to an `end` with outcome `cancelled` or `failure`), may be
 * answered from a paired phone. `OpenInputView` gains an optional `phoneGate` (`shape`,
 * `workflowId`, `stepName`, `continueOptionId`, `stopOptionId`) on such a gate; the mobile attention
 * item and `mobile.commandPrepare`'s presentation gain the same optional `phoneGate`
 * (`MobilePhoneGateSchema`), sent only to a device that may answer it; and the consequence keys
 * `ANSWER_CONTINUE` and `ANSWER_STOP` join `MOBILE_CONSEQUENCES`. A phone detects the feature by the
 * member alone, never by this minor: an item without `phoneGate` is answered on the desktop. Numbered
 * after 2.179 had landed, as 2.161 and 2.164 were: a daemon at 2.173 or later does not by that alone
 * have it. Additions: optional members on objects that are not strict, and two keys in a map a
 * client reads by key (an unknown key reads as no wording).
 *
 * 2.173 (#2465, evals; incubating flag `evals`) marks the runs of an eval trial: an optional
 * `evalTrial` on `RunSummaryView` (experiment, trial, case, variant and repeat), and an optional
 * `evalTrials` (`exclude`, `include` or `only`) on `runs.list` and `inputs.list`. Both leave trials
 * out unless asked, or unless the call names a run or a parent; a store-wide `search`,
 * `artifacts.list`, `operator.read` or phone read always leaves them out. `runs.start` and
 * `runs.admit` refuse a caller's own `evalTrial`. A daemon with the flag off never creates one, and
 * an older daemon ignores the filter, having no trials. 2.172 is assigned to #476. Landed
 * after 2.179. An addition.
 *
 * 2.174 (#2474, evals; incubating flag `evals`) adds the reads `evals.suites.list`,
 * `evals.experiments.list`, `evals.experiments.get` and `evals.trials.list`, under `runs.read`.
 * Listed in `hello.methods` only with the flag on. An addition: ask `hello.methods`.
 *
 * 2.175 (#2474, evals; the same flag) adds `evals.plan`, `evals.start` and `evals.regrade` under
 * `runs.start`, and `evals.cancel` under `runs.control`. Absent on a `--read-only` daemon.
 *
 * 2.176 (#2474, evals; the same flag) adds the `evals.changed` notification, for a holder of
 * `runs.read` who may see the experiment. A client from before it drops it as a method it does not
 * know. 2.174 to 2.176 landed after 2.200, so a daemon below that may have none of them.
 *
 * 2.177 (#2476, evals; the same flag) adds `evals.suites.get`, `evals.suites.choices`,
 * `evals.suites.check` and `evals.suites.save` under `config.write`, and `evals.cases.fromRun` under
 * `runs.read` and `artifacts.read`, for a person who writes a suite in a client. Absent on a
 * `--read-only` daemon. An addition: ask `hello.methods`, since it landed after 2.200.
 */
/**
 * 2.179 (#2440, one-off workflows; incubating flag `one-off-workflows`) adds optional `oneOff` (the
 * task and the graph's digest) and `turnLimit` (`{ max }` agent turns over the run and those below
 * it) to `RunSummaryView`, both from the root run's `run.created`. The shapes of the coordinator's
 * `check_one_off_workflow` and `run_one_off_workflow` tools are in `one-off.ts`; no method is new.
 * 2.172-2.178 are assigned to other changes, so a daemon at 2.179 does not by that alone have
 * them. An addition.
 */
/**
 * 2.180 (#454, #1852; experimental flag `feedback-triggers`) adds `triggers.settleEffect` under
 * `triggers.manage`: a person stops a feedback trigger's push or comment whose outcome Orrery cannot
 * decide, so its pull request can take new feedback. In `hello.methods` only where
 * `triggers.setEnabled` is. Effect reasons may now be `settled-by-person`; reasons travel as strings,
 * so an older client shows the code. Landed after 2.201, so a daemon at
 * 2.180 or above does not by that alone have it. An addition.
 */
/**
 * 2.181 (#1652) adds an optional `tasksUnavailable: true` to a live session's diagnostics: the agent
 * did not list its background tasks, so an empty `tasks` says nothing. It is a field of its own
 * because a client from before refuses a value `unavailable` did not have. A Codex app-server
 * session now lists its background terminals in `tasks` and takes `stop-task`. Landed after 2.200, so a daemon at
 * 2.181 or above does not by that alone have it. An addition.
 */
/**
 * 2.192 removes one method and adds one refusal detail.
 *
 * - `templates.assign` is gone (#1810). It rewrote a workflow file directly, outside workflow drafts;
 *   a step's template is chosen in the workflow's draft. Within a major because its absence is an
 *   answer every client already handles: `hello.methods` never listed it on a read-only daemon or for
 *   a principal without `config.write`, and the only client that called it (the app, up to 0.8) offers
 *   its form only while the method is listed. Calling it is `PROTOCOL_METHOD`.
 * - An `inputs.answer` that recorded its answer but could not continue the run carries
 *   `details.executionDenied: "AUTH_FORBIDDEN"` beside `answerRecorded` and `executionResumeRequired`
 *   when the credential running the run is current but was narrowed (#409). Sent only to the run's own
 *   principal. The code stays `RUN_STATE`.
 *
 * 2.180-2.191 are assigned to other changes, so a daemon at 2.192 does not by that alone have them.
 */
/**
 * 2.183 (#2380) adds the optional `reads` to `hello`'s params: the protocol whose replies the client
 * can parse, which is its own build's `PROTOCOL_VERSION`. `protocol` cannot say it, because clients
 * offer the oldest daemon they work with (`CLIENT_PROTOCOL`, 2.0), so a container deployment (2.160)
 * was withheld from every one of them. `reads` never takes part in the negotiation, and an older
 * daemon ignores it. Numbered while 2.172-2.178 and 2.180-2.182 were assigned to other work. An addition.
 */
/**
 * 2.189 (#2255; flag `coordinator`) says what answers in a coordinator thread: an optional `host`
 * (`CoordinatorHostViewSchema`: `agentId`, `model`) on an open thread's view, and on
 * `coordinator.threads.list` with the agent alone. A `host` without `agentId` means the daemon has no
 * coordinator agent; no `host` means an older daemon, which a client shows as not reported.
 * Numbered while 2.172-2.178, 2.180-2.182 and 2.184-2.188 were assigned to other changes, so a
 * daemon at 2.189 does not by that alone have them.
 * An addition.
 */
/**
 * 2.185 (#345) adds an optional `tokens` to the `usage` of a `runs.get`'s `operations`
 * (`RunTokensViewSchema`): the input, cached input and output tokens the run's agents reported, with
 * how many sessions that counts and how many of those are a lower bound. An `agent.update` carries the
 * same totals as they are reported (`tokens`, beside `cost`). 2.172-2.178, 2.180-2.182 and 2.184 are
 * assigned to other changes, so a daemon at 2.185 does not by that alone have them. An addition.
 */
/**
 * 2.186 (#345, incubating flag `usage-ledger`) adds `usage.summary` (`runs.read`): what the agent turns
 * of a window used, from the usage ledger, in total and by agent, model, project, account, workflow or
 * step. Listed in `hello.methods` only while the flag is on. Landed after 2.201, so a daemon at 2.186 or
 * above does not by that alone have it. An addition.
 */
/**
 * 2.187 (#2331, the daemon dashboard; experimental flag `daemon-dashboard`) adds optional
 * `configuredMembers` to a hub's `dashboard.fleet` packet (dashboard schema minor 4): the member ids
 * its saved configuration lists, only while they are not the ones the running daemon reads, so a
 * page can say that a restart is pending. It landed after 2.200, so a daemon at
 * 2.200 does not by that alone have it: look for the field. An addition.
 */
/**
 * 2.188 (#2253, agent-designed views; experimental flag `agent-ui`) adds an optional `subject`
 * (`{ idKind, id, workflowId? }`) to the `rows` of a `ui.data.query` answer: the one object every row belongs
 * to, sent for `run.steps` (the run, with the `workflowId` it ran) and `workflow.nodes` (the workflow), so a client can open the
 * step or the node a row names. The view spec is unchanged and no spec can name it. 2.180-2.182
 * and 2.184-2.187 are assigned to other changes, so a daemon at 2.188 does not by that alone have them: a client
 * reads `subject` and never gates on the minor. Landed after 2.200, so a daemon at 2.200 may not have it either.
 * An addition.
 */
/**
 * 2.193 (#2534, remote files; incubating flag `remote-files`) adds `files.stat` and `files.read`,
 * both under `artifacts.read` and the visibility of the run a file belongs to. `files.stat` answers
 * what a file is (its name, media type, size and the hash of the version it would be sent as), or
 * why it is not sent. `files.read` answers one piece of at most 1 MiB, base64, of exactly the
 * version named by that hash; any other is refused with the new code `FILE_CHANGED`. A file is
 * named by a `FileRef`, a union by `kind`, and the one kind here is `artifact`; a daemon refuses a
 * kind it does not know as invalid params. A client learns that a daemon has the two from
 * `hello.methods`, never from the minor. 2.180-2.192 belong to other changes, so a daemon at 2.193
 * does not by that alone have them. An addition.
 */
/**
 * 2.194 (#2536, remote files; incubating flag `remote-files`) adds the pictures and audio an agent
 * returned: optional `media` (`id`, `mediaType`, `size`, `contentHash`, optional `name`) and
 * `mediaOmitted` (`reason`, `detail`) on the update of an `agent.update` event, and the `media`
 * file ref (`runId`, `mediaId`) for `files.stat` and `files.read`, which are 2.193 (#2534). A
 * client that does not know the fields shows the `[image]` note in the update's text. 2.180-2.193
 * are assigned to other changes, so a daemon at 2.194 does not by that alone have them. An addition.
 */
/**
 * 2.195 (#2539, remote files; incubating flag `remote-files`) adds the `workspace` file ref
 * (`runId`, optional `stepRunId`, `path`) for `files.stat` and `files.read`: a file in the folder a
 * run works in. It needs the new permission `files.read` besides `runs.read`, and is refused as
 * `FILE_NOT_FOUND`, one answer for every path that is not served. `operator.discover` gains optional
 * `scope.allPermissions`, every permission the caller holds; `scope.permissions` stays the list an
 * earlier client has room for (32) and leaves `files.read` out. A client reads the two through
 * `discoveredPermissions`. 2.180-2.194 are assigned to other changes, so a daemon at 2.195 does not
 * by that alone have them. An addition.
 */
/**
 * 2.196 (#2544, remote files; incubating flag `remote-files`) adds `files.list`: the files of a run
 * or of one of its steps, a page at a time (`file-list.ts`). It needs `artifacts.read` and the run;
 * files in the folder the run worked in need what a `workspace` ref needs (2.195) and are otherwise
 * left out with `withheld: true`. `incomplete` says in sentences why files may be missing. A paired
 * phone and the web dashboard do not have it. 2.180-2.195 are assigned to other changes, so a daemon
 * at 2.196 does not by that alone have them: ask `hello.methods`. An addition.
 */
/**
 * 2.197 (#2547, remote files; both the `daemon-dashboard` and the incubating `remote-files` flag)
 * adds `dashboard.files` and its `files` packet (dashboard-files.ts, packet schema minor 5): a run's
 * deliverables and the pictures and audio its agents returned, each with its name, type, size and
 * step, and either an opaque `file` or the sentence that says why it is not sent. The part needs
 * `artifacts.read`. The bytes are not RPC: a browser session gets them from
 * `GET /dashboard/api/files/<file>`, by way of `files.stat` and `files.read` (2.193). `daemon` works
 * as on the other row reads, without `file`: a hub relays the list and no bytes. The `session`
 * packet gains optional `files: true` on a daemon that answers it. 2.195 and 2.196 are assigned to
 * other changes, so a daemon at 2.197 does not by that alone have them. An addition.
 */
/**
 * 2.198 (#2548, incubating flags `mobile-companion` and `remote-files`, both on) lets a paired phone
 * see the pictures and files of a run: `mobile.fileStat` and `mobile.filePiece` (`mobile-files.ts`)
 * for an `artifact` or `media` ref, the session capabilities `files` and `fileBodies`, and optional
 * `files` (names, types and sizes) on the run of `mobile.run` and on a `mobile.attention` item. A
 * phone that does not know the fields drops them. 2.195-2.197 are assigned to other remote files
 * work, so a daemon at 2.198 does not by that alone have them: ask `hello.methods`. Additions.
 */
/**
 * 2.199 (#2545, remote files; incubating flag `remote-files`) adds optional `knownHash` to the params
 * of `files.stat`: the version the caller has. While the daemon would send that very version it
 * answers `{ unchanged: true, contentHash }` in place of `file`, for a workspace file without copying
 * or reading it again where the host can tell that it did not change. The params are strict, so a
 * daemon that takes it lists `knownHash` in the new `hello.fileFields`, and a caller asks that list,
 * never the minor. Nothing sent before is sent differently. An addition.
 */
/**
 * 2.200 (#1819) lets a Windows or macOS daemon report its CPU and memory in the
 * `operator.hostResources` snapshot: the sources `node-os-cpus` and `node-os-memory`, and a
 * `freeBytes` of null where the system reports available memory only (Windows). The snapshot is a
 * closed shape, so they are sent only to a client that asks with the new optional
 * `operator.hostResources` parameter `protocol` at 2.200 or later; anyone else is told, as before,
 * that the platform is unsupported. `dashboard.overview` takes the same parameter for a hub's read
 * of a member. A daemon without the parameter refuses it, so a daemon that takes it lists the two
 * methods in the new optional `hostReadingMethods` of `hello` and `operator.discover`, and a client
 * sends it only then, never on the strength of a minor. 2.184-2.199 are assigned to other changes, so
 * a daemon at 2.200 does not by that alone have them. An addition.
 */
/**
 * 2.182 (#2446) lets `workflowDrafts.create` start from a one-off run: `from: { kind: "run", runId }`
 * makes a draft of the graph that run recorded, for a caller who may read the run. The optional
 * `sources` of `workflowDrafts.listNew` names the kinds of `from` the daemon takes, so a client asks
 * that and not the version: 2.183, 2.193 and 2.200 landed before this and do not have it. The
 * coordinator's `create_workflow_draft` does not take a run. An addition.
 */
/**
 * 2.201 (#2073; experimental flag `hooks`) says how a command hook on Windows ended. `hooks.test` may
 * answer `containment: "job-object"`, and its answer, a delivery in `hooks.deliveries.list` and the
 * `hook.ran` event may carry `assurance: "job"` beside `completion: "observed"`: the hook's Job Object
 * was shown empty, which is not the `verified` of a pid namespace but which Orrery accepts. The two
 * answers' schemas are strict, so both values are sent only to a client that asks with the new
 * optional parameter `assurance: true`; anyone else, and `hooks.deliveries.retry`, gets the bare
 * `observed`. An older reader of `hook.ran` drops the field and sees the same. A daemon without the
 * parameter refuses it, so the daemon names it in the new optional `hello.hookFields` and a client
 * sends it only then, never on the strength of a minor. 2.172-2.178, 2.180-2.182 and 2.184-2.199 are
 * assigned to other work, so a daemon at 2.201 does not by that alone have them. An addition.
 */
/**
 * 2.190 (#1407, project memory; experimental flag `project-memory`) adds `memory.history`
 * (`memory.read`): the moves one note the caller may see has made, read from the memory journal.
 * Landed after 2.201, so a daemon at 2.190 or above may not have it: a client reads
 * `hello.methods` and never the minor. An addition.
 */
export const PROTOCOL_VERSION: ProtocolVersion = { major: 2, minor: 201 };

/**
 * The previous major this build still speaks, as its last minor, or `undefined` when there is
 * no window open (#880, docs/UPDATING.md "Protocol compatibility window").
 *
 * The rule, kept in this one constant so the two sides cannot disagree:
 *
 * - When a release bumps `PROTOCOL_VERSION.major` to N, it sets this to the final N-1.x.
 *   For that release a daemon accepts N-1 clients, and the app connects to N-1 daemons
 *   with everything N added switched off by capability and explained.
 * - The next major replaces it with the final N.x, so N-1 leaves: the window is one major
 *   wide and one release long, never more. N-2 is refused with a protocol message.
 * - Whatever the major changed has to stay readable to an N-1 peer: the major that sets
 *   this owns the projection of every message it reshaped (capabilities, methods and
 *   events, not only the version negotiation), and it stays `undefined` until that
 *   projection is verified. The N-1 fixtures in
 *   `packages/protocol/test/protocol-window.test.ts` and `packages/app/test/protocol-window.test.ts` are the check.
 * - Store epochs are not part of it. A store migration still needs the matching daemon.
 *
 * It is `undefined` for 2.x because 2.0 was cut before the window existed: a 1.10 client
 * parses `hello.capabilities` and the event payloads with closed schemas, so it cannot read
 * a 2.x daemon safely (see 2.0 above) and stays refused. 3.0 is the first major that ships
 * with a window, and 2.1 is the first daemon that understands a 3.0 client's `fallback`.
 */
export const PREVIOUS_PROTOCOL: ProtocolVersion | undefined = undefined;

/** The versions one side speaks: its own, and the previous major while a window is open. */
export interface ProtocolWindow {
  readonly current: ProtocolVersion;
  readonly previous?: ProtocolVersion;
}

/** This build's window, as a daemon: what it answers `hello` in. */
export const PROTOCOL_WINDOW: ProtocolWindow = windowOf(PROTOCOL_VERSION, PREVIOUS_PROTOCOL);

/**
 * The oldest daemon this build's clients work with on the current major, which is what they
 * offer in `hello` instead of `PROTOCOL_VERSION`. The minor rule refuses a daemon older in
 * minor than the client's offer, so offering this build's own minor would strand every daemon
 * on an earlier minor of the same major the moment a desktop updates.
 *
 * Raise its minor only when the app starts to depend *unconditionally* on something that
 * minor added. A feature behind a capability or `hello.methods` does not need it: an older
 * daemon simply does not advertise it. 2.1 adds only the daemon's reading of `fallback`,
 * which a client never needs, so a 2.1 app still offers 2.0 and reaches shipped 2.0 daemons.
 */
export const CLIENT_PROTOCOL: ProtocolVersion = { major: 2, minor: 0 };

/** This build's window, as a client: what it offers in `hello` and accepts back. */
export const CLIENT_PROTOCOL_WINDOW: ProtocolWindow = windowOf(CLIENT_PROTOCOL, PREVIOUS_PROTOCOL);

/** A window from a current version and an optional previous one, checked for shape. */
export function windowOf(current: ProtocolVersion, previous?: ProtocolVersion): ProtocolWindow {
  if (!previous) return { current };
  if (previous.major !== current.major - 1)
    throw new Error(
      `a protocol window spans one major: ${formatProtocolVersion(previous)} is not the major before ${formatProtocolVersion(current)}`,
    );
  return { current, previous };
}

/** Which of a window's two versions an exchange uses. */
export type ProtocolRelation = "current" | "previous";

export function formatProtocolVersion(v: ProtocolVersion): string {
  return `${v.major}.${v.minor}`;
}

/** Whether `client` may talk to `daemon`. */
export function isCompatible(client: ProtocolVersion, daemon: ProtocolVersion): boolean {
  return client.major === daemon.major && daemon.minor >= client.minor;
}

/**
 * The daemon's half of the negotiation: given what a client offered (its own version, then
 * its `fallback` if it sent one), the version the daemon answers in, or `undefined` to
 * refuse. The highest common major wins, so two peers on the same major never fall back.
 */
export function negotiateProtocol(
  offered: readonly ProtocolVersion[],
  window: ProtocolWindow = PROTOCOL_WINDOW,
): { protocol: ProtocolVersion; relation: ProtocolRelation } | undefined {
  const candidates: [ProtocolVersion, ProtocolRelation][] = [[window.current, "current"]];
  if (window.previous) candidates.push([window.previous, "previous"]);
  for (const [daemon, relation] of candidates)
    if (offered.some((client) => isCompatible(client, daemon))) return { protocol: daemon, relation };
  return undefined;
}

/**
 * The client's half: whether a daemon that answered `hello` with `daemon` speaks this
 * client's current protocol, its previous one, or neither.
 */
export function daemonRelation(
  daemon: ProtocolVersion,
  window: ProtocolWindow = CLIENT_PROTOCOL_WINDOW,
): ProtocolRelation | undefined {
  if (isCompatible(window.current, daemon)) return "current";
  if (window.previous && isCompatible(window.previous, daemon)) return "previous";
  return undefined;
}

/**
 * What a client puts in `hello`: the version it offers, its fallback while a window is open, and
 * the version whose replies this build can parse (`reads`, #2380).
 */
export function helloOffer(window: ProtocolWindow = CLIENT_PROTOCOL_WINDOW): {
  protocol: ProtocolVersion;
  fallback?: ProtocolVersion;
  reads: ProtocolVersion;
} {
  return {
    protocol: window.current,
    ...(window.previous ? { fallback: window.previous } : {}),
    reads: PROTOCOL_VERSION,
  };
}

/** The daemon's refusal sentence: what the client spoke and what this daemon accepts. */
export function describeProtocolRefusal(
  offered: readonly ProtocolVersion[],
  window: ProtocolWindow = PROTOCOL_WINDOW,
): string {
  const client = offered.map(formatProtocolVersion).join(" or ");
  const accepts = window.previous
    ? `${formatProtocolVersion(window.current)} and accepts ${window.previous.major}.x clients up to ${formatProtocolVersion(window.previous)}`
    : formatProtocolVersion(window.current);
  return `client speaks protocol ${client}, daemon speaks ${accepts}`;
}
