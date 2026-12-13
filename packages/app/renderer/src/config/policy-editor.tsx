/**
 * One agent's permission policy, as a thing you can change (#176).
 *
 * **Where it lives, and why here.** It is in `renderer/src/config/` rather than in
 * `renderer/src/agents/` because the draft model is: `use-config.ts` holds both documents,
 * both drafts, `expectedRevision` and the `CONFIG_STALE` conflict, and #175 set the rule
 * that a refused write keeps what a person typed. A second copy of that machinery under the
 * Agents surface would be a second answer to "what is unsaved", and the two would disagree
 * the first time a run answered "always" while somebody was editing. So the editor is a
 * component of the Config surface's module, and the Agents surface *mounts* it — which is
 * also what `component-api.d.ts` asks for when it says a permission policy surface is its
 * own screen and not a line on the agent card.
 *
 * **It is an inspector, not the chrome's docked panel.** The dock has one tenant already
 * (the artifact panel), and a second one would be two components deciding what is in one
 * slot. This is a panel inside the Agents surface, drawn beside the cards, which is what
 * keeps the agent it is about on screen next to it.
 *
 * What it shows, in the order Orrery evaluates it:
 *
 * - **the configured rules and the fallthrough, editable** (#1365). They are the YAML's, a
 *   person wrote them, and nothing machine-written may rewrite the hand-curated `agents:` array
 *   (ADR 0009) — so an edit here is a person's edit on the settings draft, not a write: it is
 *   reviewed and saved on Configuration, whose review confirms a permission change. This panel
 *   is the one place permissions are edited; Configuration links here.
 * - **the sidecar's rules, editable.** Remove a grant, narrow or widen one, add one by hand.
 *   Every edit is a draft on the `permissions` document, held as this agent's rules and the
 *   rules it began from (`policy-model.ts`), never as a copy of the file: the daemon writes
 *   the sidecar on every "allow always", and a copy would put back what it wrote meanwhile.
 *   Save composes the edited agents onto the file as it is and sends that as `text`, because
 *   the sidecar is JSON and `config.set`'s `patch` edits a YAML document in place.
 * - **the sidecar's plain-language rules, editable** (#701), in their own section after the
 *   grants. A judged rule decides nothing in the first-match order: a judge is asked about it
 *   only after the typed rules answered `ask`, and its yes allows one call once. So it is not
 *   numbered among the grants, and its kind is one the judged lane can open for. It is drafted
 *   and saved like a grant, through the same Save, and the file becomes version 4.
 * - **the fallthrough**, which is configuration's alone and edited with the configured rules.
 *   The sidecar cannot carry one, and a list of rules without it is half a policy.
 *
 * And one thing it deliberately does not show: **how often a rule fired.** Nothing in Orrery
 * counts auto-approvals — `decidePermission` is evaluated per tool call and no running total
 * is kept anywhere, on the wire or off it — so the "auto-approval count explained" the issue
 * asks for cannot be rendered. Rule 12: it is absent rather than approximated.
 */
import { useCallback, useLayoutEffect, useMemo, useRef, useId, type JSX } from "react";
import { CONFIG_SET_METHOD, PERMISSION_DECISIONS, TOOL_KINDS, type ConfigDocument } from "@orrery/protocol";
import type { EditIntent } from "./structured-form/contracts.js";
import { useMethodPresent, useWritability } from "../chrome/use-connection.js";
import {
  Button,
  Chip,
  ConfigField,
  Menu,
  Text,
  Time,
  focusAfterLeaving,
  formatAbsolute,
  textClass,
} from "../ui/index.js";
import { settingsUrl } from "../route-table.js";
import {
  PLAIN_RULES_SETUP_NOTE,
  POLICY_LAYERS,
  agentPolicies,
  describeRule,
  rowsFrom,
  type PermissionRow,
} from "./config-model.js";
import { useConfigurationStudio } from "./configuration-studio-context.js";
import {
  addRule,
  configuredPolicy,
  configuredRuleBase,
  removeRule,
  setDecision,
  setDefault,
  setMatch,
} from "./configured-policy.js";
import { DraftBar } from "./draft-bar.js";
import {
  JUDGED_RULE_CRITERION_MAX,
  SAVED_JUDGED_RULE_KINDS,
  composeGrants,
  grantKeys,
  firstJudgedProblem,
  handJudgedRule,
  handRule,
  isJudgedRule,
  judgedRuleProblem,
  parseSidecar,
  ruleChanges,
  rulesOf,
  sidecarRuleWarning,
  withMatch,
  type JudgedSidecarRule,
  type RuleMatch,
  type SidecarRule,
  type RuleDecision,
  type TypedSidecarRule,
} from "./policy-model.js";
import { useConfig } from "./config-context.js";
import type { ConfigFeed } from "./use-config.js";
import "./config.css";
import "./policy.css";

/**
 * The editor with the draft model behind it — what the Agents surface mounts.
 *
 * `useConfig()` reads the app's one draft model (`config-context.tsx`, #175's review): the
 * Config surface and this panel are two views of the same drafts, so a grant edited here
 * and a field edited there cannot become two answers to "what is unsaved". The panel is
 * mounted across agent switches rather than keyed by agent, so moving from one card to the
 * next keeps the draft — and closing it now keeps the draft too, because the state is above
 * the panel rather than inside it.
 */
export function PolicyPanel(props: Omit<PolicyEditorProps, "feed">): JSX.Element {
  const feed = useConfig();
  return <PolicyEditor {...props} feed={feed} />;
}

/** The one document this panel writes. Named once so nothing can write the YAML by accident. */
const DOCUMENT: ConfigDocument = "permissions";

/**
 * The menus' "not narrowed at all" entry, and it is an object rather than a word.
 *
 * `undefined` is a value the match may hold, so "any" needs an identity of its own. A string
 * sentinel had to be one no vocabulary could ever contain — the one here was a word with a
 * NUL byte in front of it, which is a trick rather than a type — and it was still compared
 * by equality against real choices. `Menu` hands the chosen item back by reference, so one
 * object compared with `===` asks the question actually being asked: was it *this* entry.
 */
const ANY_ITEM = { id: "any", label: "Any" } as const;

export interface PolicyEditorProps {
  /** The agent whose policy this is. */
  agentId: string;
  /** The shared draft model — one per mounting, never one per row. */
  feed: ConfigFeed;
  /** Open an `orrery://` URL: Configuration, where an edit to a configured rule is reviewed and saved. */
  onOpen?: (url: string) => void;
  onClose: () => void;
  /** Whether the daemon is answering, so the provenance timestamps stop reading as relative. */
  live: boolean;
  /** The clock, injectable so a test can assert the `addedAt` a hand-added rule gets. */
  now?: () => string;
}

export function PolicyEditor({ agentId, feed, onOpen, onClose, live, now }: PolicyEditorProps): JSX.Element {
  const writability = useWritability();
  /* The method this panel calls, asked for by name: `runs.control` is one word covering
     several dispatch tables, and only `hello.methods` says whether this daemon was given a
     configuration to write (`methodPresent`). */
  const canSet = useMethodPresent(CONFIG_SET_METHOD);

  const data = feed.state.phase === "ready" ? feed.state.data : undefined;
  const draft = feed.draftOf(DOCUMENT);
  const save = feed.saveStateOf(DOCUMENT);

  /* The file as it is, and the document the draft would make of it: the edited agents'
     rules written onto the file as it is now, which is what Save sends, so a grant the daemon
     wrote meanwhile is drawn and kept. Both parsed rather than compared as text: the daemon
     canonicalises key order, so bytes are not the question and the revision is
     (`policy-model.ts`). */
  const onDisk = useMemo(() => (data ? parseSidecar(data.permissions.text) : undefined), [data]);
  const held = useMemo(
    () => (onDisk && draft?.kind === "grants" ? composeGrants(onDisk, draft.agents).document : onDisk),
    [draft, onDisk],
  );
  /* A plain-language rule the daemon would refuse holds Save here, so the row's own note that
     Save is blocked is true (#701 review). */
  const judgedProblem = useMemo(() => (held ? firstJudgedProblem(held) : undefined), [held]);

  const policy = useMemo(
    () => (data ? agentPolicies(data.effective).find((entry) => entry.agentId === agentId) : undefined),
    [agentId, data],
  );

  const rules = useMemo<readonly SidecarRule[]>(() => (held ? rulesOf(held, agentId) : []), [held, agentId]);
  const changes = onDisk && held ? ruleChanges(onDisk, held) : 0;

  /** Replace this agent's rules in the draft. The file's rules for it are its base at the first edit. */
  const write = useCallback(
    (next: readonly SidecarRule[]) => {
      if (!onDisk) return;
      feed.setGrants(agentId, rulesOf(onDisk, agentId), next);
    },
    [agentId, feed, onDisk],
  );

  const editRule = useCallback(
    (index: number, patch: Partial<TypedSidecarRule> | Partial<JudgedSidecarRule>) =>
      write(rules.map((rule, at) => (at === index ? { ...rule, ...patch } : rule))),
    [rules, write],
  );
  const editMatch = useCallback(
    <K extends keyof RuleMatch>(index: number, key: K, value: RuleMatch[K]) => {
      const rule = rules[index];
      if (rule) editRule(index, { match: withMatch(rule.match, key, value) });
    },
    [editRule, rules],
  );

  /* Where focus goes when a grant leaves the list holding it. **Remove** takes its own row out
     of the document, and the Remove focused inside it with the row, so focus would fall to
     the page body; a re-read that no longer has the grant does the same to a field inside it.
     The row reports, on its way out, that it was holding focus (`Grant`), and the list puts
     focus on the Remove of the grant that took its place: the next one, or the one before it
     when it was the last (`focusAfterLeaving` — the claims list's rule), or **Add a grant**
     when the list is now empty. The section itself is the last resort, for a list whose
     controls went in the same commit. A row that leaves *without* focus reports nothing, so
     focus a person has put somewhere else stays where they put it. */
  const section = useRef<HTMLElement>(null);
  const list = useRef<HTMLOListElement>(null);
  const judgedSection = useRef<HTMLElement>(null);
  const judgedList = useRef<HTMLOListElement>(null);
  const keys = useMemo(() => grantKeys(rules), [rules]);
  /* The two lists the file's rows are drawn in (#701): the typed grants, numbered in
     evaluation order, and the plain-language rules apart from them. Each row keeps its index
     in the file, which is what an edit or a removal addresses. */
  const typed = useMemo(
    () => rules.flatMap((rule, index) => (isJudgedRule(rule) ? [] : [{ rule, index, key: keys[index]! }])),
    [keys, rules],
  );
  const judged = useMemo(
    () => rules.flatMap((rule, index) => (isJudgedRule(rule) ? [{ rule, index, key: keys[index]! }] : [])),
    [keys, rules],
  );
  const typedKeys = useMemo(() => typed.map((row) => row.key), [typed]);
  const judgedKeys = useMemo(() => judged.map((row) => row.key), [judged]);
  /* The rows as the last commit drew them, and the one that left it holding focus — written
     by the row's own unmount, in the same commit as the effect below that reads it. */
  const drawn = useRef({ typed: typedKeys, judged: judgedKeys });
  const leftHoldingFocus = useRef<string | undefined>(undefined);
  const onLeaveHoldingFocus = useCallback((key: string) => {
    leftHoldingFocus.current = key;
  }, []);

  /* Layout, not passive: the row has just gone and focus is on the body, and moving it in the
     same frame means there is never a painted moment, or a keystroke, with it there. */
  useLayoutEffect(() => {
    const before = drawn.current;
    drawn.current = { typed: typedKeys, judged: judgedKeys };
    const gone = leftHoldingFocus.current;
    leftHoldingFocus.current = undefined;
    if (gone === undefined || typedKeys.includes(gone) || judgedKeys.includes(gone)) return;
    // Something in this same commit has already put focus somewhere: it is not lost.
    if (document.activeElement !== null && document.activeElement !== document.body) return;
    // The list the row left is the one focus stays in: a plain-language rule's neighbour is
    // another plain-language rule, or that section's Add.
    const inJudged = before.judged.includes(gone);
    const [was, now, into, region] = inJudged
      ? [before.judged, judgedKeys, judgedList, judgedSection]
      : [before.typed, typedKeys, list, section];
    const at = focusAfterLeaving(was, now, gone);
    const remove =
      at === undefined ? null : (into.current?.children[at]?.querySelector<HTMLElement>("[data-grant-remove]") ?? null);
    const add = region.current?.querySelector<HTMLElement>("[data-grant-add]") ?? null;
    (remove ?? add ?? region.current)?.focus();
  }, [typedKeys, judgedKeys]);

  const configured = policy ? rowsFrom(policy, "config") : [];
  /* Orrery's own floor, appended after the sidecar (#140). Read-only like the configured
     rules and for a stronger reason: those at least have a file to be edited in. */
  const defaults = policy ? rowsFrom(policy, "default") : [];
  const editable = canSet && held !== undefined;

  return (
    /* Focusable from script and never a `Tab` stop: the Agents surface puts focus here when the
       panel opens, so the landmark is announced by name and the next Tab enters the editor. */
    <aside className="orrery-policy" aria-label={`Permissions for ${agentId}`} tabIndex={-1}>
      <div className="orrery-policy__head">
        <Text style="heading" as="h2">
          Permissions
        </Text>
        {/* The same id the card is named by, and kept whole the same way: one line, cut at
            its end only when the panel cannot hold it, with the id in its title. */}
        <span className={`orrery-id ${textClass("mono-strong")} orrery-policy__agent`} title={agentId}>
          {agentId}
        </span>
        <span className="orrery-spacer" />
        {/* No warning on Close any more: the draft is held above this panel (#175's
            review), so closing it puts the edits down rather than throwing them away. */}
        <Button size="sm" tone="ghost" onClick={onClose}>
          Close
        </Button>
      </div>
      {changes > 0 && (
        <Text style="caption" className="orrery-policy__none">
          Unsaved grant edits are kept while you look elsewhere. They are written only by Save.
        </Text>
      )}

      {feed.state.phase === "loading" && <Text style="caption">Reading the policy…</Text>}
      {feed.state.phase === "error" && (
        <Text style="caption" className="orrery-policy__none">
          {`Could not read the configuration: ${feed.state.error.code}: ${feed.state.error.message}`}
        </Text>
      )}

      {data && (
        <>
          <Text style="caption" className="orrery-policy__intro">
            In the order Orrery evaluates it: the rules in the config first, then the ones written to the sidecar, then
            Orrery&apos;s own defaults. Sidecar allows marked ignored do not participate. Among the remaining rules, the
            first rule that matches decides, and anything no rule matches takes the fallthrough below. Written rules
            below include unsaved edits; only Save writes them.
          </Text>

          {/* The configured half (#1365): edited here, as edits on the settings draft, and saved
              through Configuration's review so a permission change is confirmed before it is
              written. Without a settings draft to edit (a read-only daemon, or no daemon target yet),
              it is the effective policy's list, read-only. */}
          <ConfiguredRules
            agentId={agentId}
            live={live}
            canSet={canSet && writability.can}
            fallbackRows={configured}
            effectiveDefault={policy?.default}
            {...(onOpen ? { onOpen } : {})}
          />

          {/* The written half. Focusable from script and never a `Tab` stop: it is where focus
              goes when the last grant leaves with no Add a grant to land on, and when Save or
              Discard empties the draft and the save bar leaves. */}
          <section ref={section} className="orrery-policy__section" aria-label="Written grants" tabIndex={-1}>
            <div className="orrery-policy__section-head">
              <Text style="label-strong">Written by &quot;allow always&quot;</Text>
              <Chip>sidecar</Chip>
              <span className="orrery-spacer" />
              {editable && (
                <Button size="sm" data-grant-add="" onClick={() => write([...rules, handRule((now ?? isoNow)())])}>
                  Add a grant
                </Button>
              )}
            </div>
            <span className={`orrery-config__path ${textClass("mono-id")}`}>{data.permissions.path}</span>

            {held === undefined ? (
              <Text style="caption" className="orrery-policy__none">
                The sidecar cannot be edited here: it is not valid JSON, or a rule in it is one Orrery would refuse. It
                is left as it is. Open it in the configuration&apos;s raw view and fix it there.
              </Text>
            ) : typed.length === 0 ? (
              <Text style="caption" className="orrery-policy__none">
                Nothing has been granted with &quot;always&quot; for this agent.
              </Text>
            ) : (
              <ol ref={list} className="orrery-policy__grants">
                {typed.map(({ rule, index, key }, position) => (
                  <Grant
                    /* The rule's name, not its place (`grantKeys`): the grants after a removed
                       one keep their rows, and the one that slides into the gap is a row
                       focus can be put back on. */
                    key={key}
                    rowKey={key}
                    rule={rule}
                    agentId={agentId}
                    index={index}
                    /* The number a configured rule list ends at, continued: these rules are
                       evaluated after those, and numbering them from 1 again would draw a
                       precedence that is not the one `decidePermission` uses. Plain-language
                       rules are not counted: they are not in that order (#701). */
                    order={configured.length + position + 1}
                    live={live}
                    editable={editable}
                    onDecision={(decision) => editRule(index, { decision })}
                    onMatch={(key, value) => editMatch(index, key, value)}
                    onRemove={() => write(rules.filter((_, at) => at !== index))}
                    onLeaveHoldingFocus={onLeaveHoldingFocus}
                  />
                ))}
              </ol>
            )}
          </section>

          {/* The plain-language rules (#701): the sidecar's too, drafted and saved with the
              grants, but drawn apart because they are not in the first-match order. */}
          {held !== undefined && (
            <section
              ref={judgedSection}
              className="orrery-policy__section"
              aria-label="Plain-language rules"
              tabIndex={-1}
            >
              <div className="orrery-policy__section-head">
                <Text style="label-strong">Plain-language rules</Text>
                <Chip>sidecar</Chip>
                <span className="orrery-spacer" />
                {editable && (
                  <Button
                    size="sm"
                    data-grant-add=""
                    onClick={() => write([...rules, handJudgedRule((now ?? isoNow)())])}
                  >
                    Add a plain-language rule
                  </Button>
                )}
              </div>
              <Text style="caption" className="orrery-policy__none">
                A rule in a sentence, for reads. When the rules above answer ask on a file Orrery reads for the agent, a
                judge on your own key decides whether the read fits the sentence. A yes allows that one read once;
                anything else goes to you, searches and reads the agent makes itself included. A judge is used only in a
                session given one. {PLAIN_RULES_SETUP_NOTE}
              </Text>
              {judged.length === 0 ? (
                <Text style="caption" className="orrery-policy__none">
                  No plain-language rules for this agent.
                </Text>
              ) : (
                <ol ref={judgedList} className="orrery-policy__grants">
                  {judged.map(({ rule, index, key }, position) => (
                    <JudgedGrant
                      key={key}
                      rowKey={key}
                      rule={rule}
                      agentId={agentId}
                      index={index}
                      position={position + 1}
                      live={live}
                      editable={editable}
                      onCriterion={(criterion) => editRule(index, { judge: { criterion } })}
                      onMatch={(key, value) => editMatch(index, key, value)}
                      onRemove={() => write(rules.filter((_, at) => at !== index))}
                      onLeaveHoldingFocus={onLeaveHoldingFocus}
                    />
                  ))}
                </ol>
              )}
            </section>
          )}

          {/* Orrery's floor, last. Its own group because it is neither of the documents: no
              path under it, no link out of it, and nothing here or on the Config surface
              that can edit it — the way to change it is to write a `default:` in the
              config, which opts out of these rules entirely (#140). */}
          {defaults.length > 0 && (
            <section className="orrery-policy__section" aria-label={POLICY_LAYERS[2].title}>
              <div className="orrery-policy__section-head">
                <Text style="label-strong">{POLICY_LAYERS[2].title}</Text>
                <Chip>default</Chip>
              </div>
              <Text style="caption" className="orrery-policy__none">
                Orrery&apos;s own floor, applied because the config left the fallthrough unset. No file holds them, so
                there is nothing to open and nothing to edit; writing a fallthrough in the config opts out of them.
              </Text>
              <ol className="orrery-config__rules">
                {defaults.map((row) => (
                  <li key={row.order} className="orrery-config__rule">
                    <span className={`orrery-config__order ${textClass("mono-id")}`}>{row.order}</span>
                    <span className={`orrery-config__rule-text ${textClass("mono-body")}`} title={row.text}>
                      {row.text}
                    </span>
                    <Chip>{row.source}</Chip>
                  </li>
                ))}
              </ol>
            </section>
          )}

          {/* Said once, here, because the issue asks for it and the runtime cannot supply it. */}
          <Text style="caption" className="orrery-policy__none">
            Orrery does not count how often a rule fired: permission decisions are evaluated per tool call and no
            running total is kept, so there is no auto-approval count to show.
          </Text>
        </>
      )}

      {/* Absent where there is nothing to send to — file mode and a read-only daemon have no
          `config.set` at all, and a greyed Save on a viewer reads as broken. */}
      {canSet && changes > 0 && (
        <DraftBar
          changes={changes}
          busy={save.busy}
          {...(save.conflict === undefined ? {} : { conflict: save.conflict })}
          {...(save.message === undefined ? {} : { message: save.message })}
          {...(!writability.can
            ? { disabledReason: writability.reason }
            : judgedProblem !== undefined
              ? {
                  disabledReason: `A plain-language rule for ${judgedProblem.agentId} needs fixing first: ${judgedProblem.problem}`,
                }
              : {})}
          note="Saving rewrites only the agents you edited. Rules you did not touch keep when they were added and what for."
          /* Save or Discard emptied the draft, and the bar went with the button pressed: focus goes
             to the Written grants, the list the draft was editing, as the Config surface's goes
             to its document. */
          returnFocus={() => section.current}
          onValidate={() => feed.validate(DOCUMENT)}
          onSave={() => feed.save(DOCUMENT)}
          onDiscard={() => feed.discard(DOCUMENT)}
          onReload={() => feed.reloadDraft(DOCUMENT)}
        />
      )}
    </aside>
  );
}

interface ConfiguredRulesProps {
  agentId: string;
  live: boolean;
  /** Whether this daemon takes a configuration write and the connection allows one. */
  canSet: boolean;
  /** The effective policy's configured rows, drawn read-only when there is no draft to edit. */
  fallbackRows: readonly PermissionRow[];
  /** The fallthrough Orrery evaluates with, which may be its own when the config sets none. */
  effectiveDefault: string | undefined;
  onOpen?: (url: string) => void;
}

/**
 * The agent's configured rules and fallthrough, edited where a person looks for them (#1365).
 *
 * Every edit goes onto the configuration studio's draft — the one the settings form writes —
 * and is saved from Configuration, whose review confirms a permission change before it is
 * written. So this section has no Save of its own: it says the draft is waiting and links to
 * where it is saved, and the settings form there shows a link back here instead of fields.
 */
function ConfiguredRules({
  agentId,
  live,
  canSet,
  fallbackRows,
  effectiveDefault,
  onOpen,
}: ConfiguredRulesProps): JSX.Element {
  const studio = useConfigurationStudio();
  const value = studio?.value;
  const policy = useMemo(() => (value === undefined ? undefined : configuredPolicy(value, agentId)), [value, agentId]);
  /* Why the rules cannot be edited here right now, said rather than left as a dead control. */
  const blocked =
    studio === undefined || policy === undefined
      ? undefined
      : !canSet
        ? "This daemon does not take configuration writes, so these rules are shown as written."
        : studio.mode !== "form"
          ? "The configuration is open in Edit YAML. Edit these rules there, or switch Settings back to Form."
          : studio.editAccess([]).allowed
            ? undefined
            : (studio.reason("validate") ?? "The configuration cannot be edited right now.");
  const editable = studio !== undefined && policy !== undefined && blocked === undefined;
  const edit = (edits: readonly EditIntent[]) => {
    if (editable && edits.length > 0) studio.edit(edits);
  };
  const keys = useMemo(() => policy?.rules.map((rule) => `config:${rule.index}`) ?? [], [policy]);
  /* A removed rule took focus with it: it goes to the section's Add a rule, or the section. */
  const section = useRef<HTMLElement>(null);
  const lostFocus = useRef(false);
  const onLeaveHoldingFocus = useCallback(() => {
    lostFocus.current = true;
  }, []);
  useLayoutEffect(() => {
    if (!lostFocus.current) return;
    lostFocus.current = false;
    if (document.activeElement !== null && document.activeElement !== document.body) return;
    (section.current?.querySelector<HTMLElement>("[data-configured-add]") ?? section.current)?.focus();
  });

  return (
    <section ref={section} className="orrery-policy__section" aria-label="Configured rules" tabIndex={-1}>
      <div className="orrery-policy__section-head">
        <Text style="label-strong">From the config</Text>
        <Chip>config</Chip>
        <span className="orrery-spacer" />
        {editable && (
          <Button size="sm" data-configured-add="" onClick={() => edit(addRule(policy, value))}>
            Add a rule
          </Button>
        )}
      </div>
      {policy === undefined ? (
        <>
          <Text style="caption" className="orrery-policy__none">
            {studio === undefined
              ? "These are the config's own rules, written in the configuration file."
              : "The configuration has no agent entry with this id, so its rules cannot be edited here."}
          </Text>
          {fallbackRows.length === 0 ? (
            <Text style="caption" className="orrery-policy__none">
              No configured rules; every tool call falls through to the sidecar and then to the fallthrough.
            </Text>
          ) : (
            <ol className="orrery-config__rules">
              {fallbackRows.map((row) => (
                <li key={row.order} className="orrery-config__rule">
                  <span className={`orrery-config__order ${textClass("mono-id")}`}>{row.order}</span>
                  <span className={`orrery-config__rule-text ${textClass("mono-body")}`} title={row.text}>
                    {row.text}
                  </span>
                  <Chip>{row.source}</Chip>
                </li>
              ))}
            </ol>
          )}
          <Text style="caption">
            {effectiveDefault === undefined
              ? "The effective policy does not name this agent, so Orrery has not said what happens when no rule matches."
              : `Anything no rule matches: ${effectiveDefault}.`}
          </Text>
        </>
      ) : (
        <>
          <Text style="caption" className="orrery-policy__none">
            {blocked ??
              "Changes here join the configuration draft and are reviewed and saved in Settings, which confirms a permission change before writing it."}
          </Text>
          {studio?.dirty && onOpen !== undefined && (
            <div>
              <Button size="sm" onClick={() => onOpen(settingsUrl())}>
                Review and save in Settings
              </Button>
            </div>
          )}
          {policy.rules.length === 0 ? (
            <Text style="caption" className="orrery-policy__none">
              No configured rules; every tool call falls through to the sidecar and then to the fallthrough.
            </Text>
          ) : (
            <ol className="orrery-policy__grants">
              {policy.rules.map((entry, at) =>
                entry.kind === "typed" ? (
                  <Grant
                    key={keys[at]}
                    rowKey={keys[at]!}
                    rule={entry.rule}
                    agentId={agentId}
                    index={entry.index}
                    order={entry.index + 1}
                    live={live}
                    editable={editable}
                    configured={{ base: configuredRuleBase(policy, entry.index) }}
                    onDecision={(decision) => edit(setDecision(policy, entry.index, decision))}
                    onMatch={(key, next) => edit(setMatch(policy, entry.index, entry.rule.match, key, next))}
                    onRemove={() => edit(removeRule(policy, entry.index))}
                    onLeaveHoldingFocus={onLeaveHoldingFocus}
                  />
                ) : (
                  <li key={keys[at]} className="orrery-config__rule">
                    <span className={`orrery-config__order ${textClass("mono-id")}`}>{entry.index + 1}</span>
                    <span className={`orrery-config__rule-text ${textClass("mono-body")}`} title={entry.text}>
                      {entry.text}
                    </span>
                    <Chip>config</Chip>
                  </li>
                ),
              )}
            </ol>
          )}
          {policy.rules.some((entry) => entry.kind === "other") && (
            <Text style="caption" className="orrery-policy__none">
              A plain-language rule written in the config is edited in Edit YAML in Settings.
            </Text>
          )}
          <Choice
            label="When no rule matches"
            path={`agents[${policy.agentIndex}].permissions.default`}
            value={policy.default}
            choices={PERMISSION_DECISIONS}
            editable={editable}
            document="config"
            unset="Orrery's defaults"
            help="The fallthrough. Left unset, Orrery's own defaults below decide, then ask. The sidecar carries no fallthrough, because answering one prompt must not change the answer to every other one."
            onChoose={(next) => edit(setDefault(policy, next as RuleDecision | undefined))}
          />
        </>
      )}
    </section>
  );
}

const isoNow = (): string => new Date().toISOString();

interface GrantProps {
  /** The rule's name in the list, which is also its React key (`grantKeys`). */
  rowKey: string;
  rule: TypedSidecarRule;
  /** Whose policy this is, and where in the file the rule sits: together they are its path. */
  agentId: string;
  index: number;
  order: number;
  live: boolean;
  editable: boolean;
  onDecision: (decision: TypedSidecarRule["decision"]) => void;
  onMatch: <K extends keyof RuleMatch>(key: K, value: RuleMatch[K]) => void;
  onRemove: () => void;
  /** Said once, as the row unmounts, if focus was inside it: the list decides where it goes. */
  onLeaveHoldingFocus: (key: string) => void;
  /**
   * A configured rule's row (#1365): its path in the YAML and the document it is in. A sidecar
   * grant is addressed by agent id under `agents.<id>.rules`; a configured rule by its index.
   */
  configured?: { base: string };
}

/**
 * One written grant: the sentence it amounts to, its provenance, and the four narrowings a
 * `PermissionRule` allows a person to set.
 *
 * `path` and `pathPrefix` are both here and both text, because they are different promises —
 * one file, or a tree — and a control that offered "locations" as one box would have to
 * guess which. `scope` is the third, and it is the one that needs no path written down.
 */
function Grant({
  rowKey,
  rule,
  agentId,
  index,
  order,
  live,
  editable,
  onDecision,
  onMatch,
  onRemove,
  onLeaveHoldingFocus,
  configured,
}: GrantProps): JSX.Element {
  /* The path into the sidecar this row writes, which is what `ConfigField` says it is for:
     a form over a file a person also hand-edits has to name the key each row changes. */
  const base = configured?.base ?? `agents.${agentId}.rules[${index}]`;
  const inDocument: ConfigDocument = configured ? "config" : DOCUMENT;
  /* A configured allow the daemon would refuse is refused on Save with its reason; the
     sidecar's own warning is about a grant Orrery keeps but ignores, which a config rule is not. */
  const warning = configured ? undefined : sidecarRuleWarning(rule);
  const warningId = useId();
  const summary = describeRule({ ...rule, source: "permissions" });
  const text = warning === undefined ? summary : `Ignored by Orrery: ${summary}`;
  const row = useRef<HTMLLIElement>(null);

  /* The last moment the row can tell whether it holds focus, as `ClaimRow` does it. A layout
     effect's cleanup runs before React takes the row out of the document, so a focused Remove
     is still in it here; a moment later focus is on the body, and a row that had it looks like
     one that never did. Nothing changes these two while the row is mounted — the key is the
     one React keys it by, the callback is stable — so this runs once, on the way out. */
  useLayoutEffect(() => {
    const element = row.current;
    return () => {
      if (element?.contains(document.activeElement)) onLeaveHoldingFocus(rowKey);
    };
  }, [rowKey, onLeaveHoldingFocus]);

  return (
    <li ref={row} className="orrery-policy__grant" aria-describedby={warning === undefined ? undefined : warningId}>
      <div className="orrery-policy__grant-head">
        <span className={`orrery-config__order ${textClass("mono-id")}`}>{order}</span>
        {/* The same sentence the Config surface's read-only list draws, tagged with the
            document it is in — which for a rule in this section is always the sidecar. It
            truncates at its end in a narrow panel, so the whole of it is in its title. */}
        <span className={`orrery-config__rule-text ${textClass("mono-body")}`} title={text}>
          {text}
        </span>
        <span className="orrery-spacer" />
        {/* The default tone, and no armed second state — unlike Release on the claims list.
            Remove edits the draft and nothing else: the grant leaves this list, the save bar
            counts one change, and the file is untouched until Save, with Discard as the way
            back until then. A destructive control confirms only an act with no way back
            (docs/design/60-implementation.md), and here that act is Save, so a confirmation
            on the row would be a second commit in front of it. It was red on every grant at
            rest, which is saturation no status put on a resting screen (the brand book's
            Colour): the danger tone is for the control that commits a destructive act, like
            Release's ✕ Confirm, not for one that drafts it. */}
        {editable && (
          <Button
            size="sm"
            data-grant-remove=""
            onClick={onRemove}
            aria-label={configured ? `Remove configured rule ${order}` : `Remove grant ${order}`}
          >
            Remove
          </Button>
        )}
      </div>

      {warning !== undefined && (
        <Text style="caption" id={warningId}>
          {warning}
        </Text>
      )}

      <div className="orrery-policy__provenance">
        {rule.addedAt !== undefined && <Time at={new Date(rule.addedAt)} show={live ? "both" : "absolute"} />}
        {rule.grantedFor !== undefined && (
          <Text style="caption" className="orrery-config__granted">
            {`granted for ${rule.grantedFor}`}
          </Text>
        )}
        {rule.expiresAt !== undefined && (
          <Text style="caption" className="orrery-config__granted">
            {Date.parse(rule.expiresAt) <= Date.now()
              ? `expired ${formatAbsolute(new Date(rule.expiresAt))}; decides nothing`
              : `expires ${formatAbsolute(new Date(rule.expiresAt))}`}
          </Text>
        )}
      </div>

      <Choice
        label="Decision"
        path={`${base}.decision`}
        document={inDocument}
        value={rule.decision}
        choices={PERMISSION_DECISIONS}
        editable={editable}
        required
        onChoose={(value) => onDecision(value as TypedSidecarRule["decision"])}
      />
      <Choice
        label="Tool kind"
        path={`${base}.match.kind`}
        document={inDocument}
        value={rule.match.kind}
        choices={TOOL_KINDS}
        editable={editable}
        help="Which kind of tool call this matches. Any kind when it is not set."
        onChoose={(value) => onMatch("kind", value as RuleMatch["kind"])}
      />
      <Entry
        label="Path"
        path={`${base}.match.path`}
        document={inDocument}
        value={rule.match.path}
        editable={editable}
        help="One exact location, relative to the run's workspace — so a grant survives a fresh worktree."
        onChange={(value) => onMatch("path", value)}
      />
      <Entry
        label="Path prefix"
        path={`${base}.match.pathPrefix`}
        document={inDocument}
        value={rule.match.pathPrefix}
        editable={editable}
        help="A tree rather than a file: any location under this prefix."
        onChange={(value) => onMatch("pathPrefix", value)}
      />
      <Choice
        label="Scope"
        path={`${base}.match.scope`}
        document={inDocument}
        value={rule.match.scope}
        choices={["workspace", "outside-workspace"]}
        editable={editable}
        help="Where the call's locations are. A call with no locations at all matches neither."
        onChoose={(value) => onMatch("scope", value as RuleMatch["scope"])}
      />
      <Entry
        label="Title pattern"
        path={`${base}.match.titlePattern`}
        document={inDocument}
        value={rule.match.titlePattern}
        editable={editable}
        help="A regular expression tested against the tool call's title, used exactly as written. The rules a run writes are anchored with ^ and $; one typed here is not anchored for you, so it matches anywhere in the title unless you anchor it. A title match does not establish trustworthy exact-command approval evidence; that support remains unavailable."
        onChange={(value) => onMatch("titlePattern", value)}
      />
      <Entry
        label="Command"
        path={`${base}.match.command`}
        document={inDocument}
        value={rule.match.command}
        editable={editable}
        help="An execute call's command by its words, such as npm * or git push. A final * is any further words. A command rule can deny or ask, not allow: the words don't prove what runs. It also catches the words with options between them, inside a compound command or under sudo or bash -c, so git push catches git -C repo push."
        onChange={(value) => onMatch("command", value)}
      />
    </li>
  );
}

interface JudgedGrantProps {
  rowKey: string;
  rule: JudgedSidecarRule;
  agentId: string;
  /** Where in the agent's list as written the rule sits: its path, and its `sidecar:N` id. */
  index: number;
  /** Its place among the plain-language rules, for its Remove's name. */
  position: number;
  live: boolean;
  editable: boolean;
  onCriterion: (criterion: string) => void;
  onMatch: <K extends keyof RuleMatch>(key: K, value: RuleMatch[K]) => void;
  onRemove: () => void;
  onLeaveHoldingFocus: (key: string) => void;
}

/**
 * One plain-language rule (#701): the sentence a person wrote, and the gate that decides which
 * calls a judge is asked about at all. The gate is narrower than a grant's on purpose: its
 * kind is one the judged lane can open for, and it has no command and no title pattern to
 * set here, because a judge never decides a command and a title is the agent's own words.
 * What would make Save refuse it is said on the row as it is typed (`judgedRuleProblem`).
 */
function JudgedGrant({
  rowKey,
  rule,
  agentId,
  index,
  position,
  live,
  editable,
  onCriterion,
  onMatch,
  onRemove,
  onLeaveHoldingFocus,
}: JudgedGrantProps): JSX.Element {
  const base = `agents.${agentId}.rules[${index}]`;
  const problem = judgedRuleProblem(rule);
  const problemId = useId();
  const gate = describeRule({ match: rule.match, decision: "ask", source: "permissions" }).replace(/^ask /, "");
  const row = useRef<HTMLLIElement>(null);

  useLayoutEffect(() => {
    const element = row.current;
    return () => {
      if (element?.contains(document.activeElement)) onLeaveHoldingFocus(rowKey);
    };
  }, [rowKey, onLeaveHoldingFocus]);

  return (
    <li ref={row} className="orrery-policy__grant" aria-describedby={problem === undefined ? undefined : problemId}>
      <div className="orrery-policy__grant-head">
        <span className={`orrery-config__order ${textClass("mono-id")}`}>{`sidecar:${index}`}</span>
        <span className={`orrery-config__rule-text ${textClass("mono-body")}`} title={`judge ${gate}`}>
          {`judge ${gate}`}
        </span>
        <span className="orrery-spacer" />
        {editable && (
          <Button
            size="sm"
            data-grant-remove=""
            onClick={onRemove}
            aria-label={`Remove plain-language rule ${position}`}
          >
            Remove
          </Button>
        )}
      </div>

      {problem !== undefined && (
        <Text style="caption" id={problemId}>
          {problem}
        </Text>
      )}

      <div className="orrery-policy__provenance">
        {rule.addedAt !== undefined && <Time at={new Date(rule.addedAt)} show={live ? "both" : "absolute"} />}
        {rule.expiresAt !== undefined && (
          <Text style="caption" className="orrery-config__granted">
            {Date.parse(rule.expiresAt) <= Date.now()
              ? `expired ${formatAbsolute(new Date(rule.expiresAt))}; decides nothing`
              : `expires ${formatAbsolute(new Date(rule.expiresAt))}`}
          </Text>
        )}
      </div>

      <ConfigField
        label="Rule"
        path={`${base}.judge.criterion`}
        document="permissions"
        help={`The sentence a judge applies, at most ${JUDGED_RULE_CRITERION_MAX} characters. Say what is fine and what is not, such as: reading source, tests and docs, but never .env files.`}
      >
        {(control) =>
          editable ? (
            <textarea
              {...control}
              className={`orrery-input orrery-policy__criterion ${textClass("body")}`}
              rows={3}
              maxLength={JUDGED_RULE_CRITERION_MAX}
              value={rule.judge.criterion}
              onChange={(event) => onCriterion(event.target.value)}
            />
          ) : (
            <span {...control} className={`orrery-config__value ${textClass("body")}`}>
              {rule.judge.criterion}
            </span>
          )
        }
      </ConfigField>
      <Choice
        label="Tool kind"
        path={`${base}.match.kind`}
        value={rule.match.kind}
        choices={SAVED_JUDGED_RULE_KINDS}
        editable={editable}
        required
        help="Which calls a judge is asked about. Reads and searches only: other calls go to you."
        onChoose={(value) => onMatch("kind", value as RuleMatch["kind"])}
      />
      <Entry
        label="Path prefix"
        path={`${base}.match.pathPrefix`}
        value={rule.match.pathPrefix}
        editable={editable}
        help="Only calls under this folder, relative to the workspace. Anywhere in the workspace when it is not set."
        onChange={(value) => onMatch("pathPrefix", value)}
      />
      <Entry
        label="Path"
        path={`${base}.match.path`}
        value={rule.match.path}
        editable={editable}
        help="Only calls on this one location, relative to the workspace."
        onChange={(value) => onMatch("path", value)}
      />
    </li>
  );
}

interface ChoiceProps {
  label: string;
  path: string;
  value: string | undefined;
  choices: readonly string[];
  editable: boolean;
  required?: boolean;
  help?: string;
  /** The document the field's path is in: the sidecar, or the YAML for a configured rule (#1365). */
  document?: ConfigDocument;
  /** What an unset value reads as. "Any" for a narrowing; the fallthrough says what unset means. */
  unset?: string;
  onChoose: (value: string | undefined) => void;
}

/**
 * An enum, as a `Menu` — every popover in this app is one (AGENTS.md). An optional one
 * offers **Any**, which clears the key rather than writing a word the schema would reject.
 *
 * The `Menu` is its own accessible name (its `label` names the trigger and the list), so the
 * field's ids go on the read-only rendering and not onto the trigger, because the trigger
 * belongs to the primitive.
 */
function Choice({
  label,
  path,
  value,
  choices,
  editable,
  required,
  help,
  document = DOCUMENT,
  unset = ANY_ITEM.label,
  onChoose,
}: ChoiceProps): JSX.Element {
  const items = [
    ...(required ? [] : [unset === ANY_ITEM.label ? ANY_ITEM : { ...ANY_ITEM, label: unset }]),
    ...choices.map((choice) => ({ id: choice, label: choice })),
  ];
  return (
    <ConfigField label={label} path={path} document={document} {...(help === undefined ? {} : { help })}>
      {(control) =>
        editable ? (
          <Menu
            label={`${label}, currently ${value ?? unset.toLowerCase()}`}
            items={items}
            onChoose={(item) => onChoose(item === items[0] && !required ? undefined : item.id)}
            triggerClassName={`orrery-input ${textClass("mono-body")}`}
          >
            {value ?? unset}
          </Menu>
        ) : (
          <span {...control} className={`orrery-config__value ${textClass("mono-body")}`}>
            {value ?? unset}
          </span>
        )
      }
    </ConfigField>
  );
}

interface EntryProps {
  label: string;
  path: string;
  value: string | undefined;
  editable: boolean;
  help?: string;
  document?: ConfigDocument;
  onChange: (value: string | undefined) => void;
}

/**
 * A string narrowing. An empty box deletes the key rather than writing `""`.
 *
 * Where there is nothing to write to it degrades to text, the way `Choice` does: a
 * `--read-only` daemon has no `config.set`, and a panel of boxes that quietly refuse typing
 * is a screen promising an edit it cannot make. Read-only is a different rendering, not a
 * disabled one — the same rule the rest of this panel follows when it leaves **Save** and
 * **Remove** out rather than greying them.
 */
function Entry({ label, path, value, editable, help, document = DOCUMENT, onChange }: EntryProps): JSX.Element {
  return (
    <ConfigField label={label} path={path} document={document} {...(help === undefined ? {} : { help })}>
      {(control) =>
        editable ? (
          <input
            {...control}
            className={`orrery-input ${textClass("mono-body")}`}
            type="text"
            value={value ?? ""}
            onChange={(event) => onChange(event.target.value === "" ? undefined : event.target.value)}
          />
        ) : (
          /* "Any" and not an empty box: an unset narrowing means the rule does not narrow
             on this key, which is the same sentence `Choice` reads out. */
          <span {...control} className={`orrery-config__value ${textClass("mono-body")}`}>
            {value ?? "Any"}
          </span>
        )
      }
    </ConfigField>
  );
}
