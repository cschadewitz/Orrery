/** Provider-owned in-memory orchestration for the merged structured session and private raw editor. */
import type { ConfigGetResult, ConfigSetResult, ConfigApplyResult, FeatureFlag } from "@orrery/protocol";
import type { OrreryBridge, BridgeResult } from "../../../src/bridge.js";
import type { ConfigReview, DocumentPath, EditorTarget } from "../../../src/configuration-launch-contract.js";
import { StructuredEditorSession, type EditorSnapshot } from "./structured-form/editor-session.js";
import { atPath, projectEdits } from "./structured-form/collection-model.js";
import type { EditIntent } from "./structured-form/contracts.js";
import { reconcileConfigurationEdits } from "./reconciliation.js";
import { reopenProblems, type ReopenProblem } from "../../../src/reopen-shape.js";
import {
  bindSavedConfigurationForReopening,
  isWorkspaceConfig,
  type ReopenBinding,
} from "../first-run/reopen-binding.js";
import { hookChanges, type HookChanges } from "../hooks/hooks-model.js";
import {
  ConfigurationAdapter,
  ConfigurationRefusal,
  currentEditorTarget,
  richShape,
  safeConfigurationErrors,
  sameEditorTarget,
} from "./configuration-adapter.js";

/**
 * The one step that makes a restart-required change take effect, for the daemon the app is
 * connected to (#1358): the app's own daemon restarts with the app, any other with `orrery serve`.
 */
export function restartStep(bridge: Pick<OrreryBridge, "daemonConnection">): string {
  return bridge.daemonConnection?.read().source === "bundled"
    ? "Applied. Quit and reopen the app to restart its daemon, and the change takes effect."
    : "Applied. Restart orrery serve where this daemon runs, and the change takes effect.";
}

/** What an Apply says once it returns: the step to take when a restart is needed (#1358). */
export function applyOutcomeMessage(
  outcome: ConfigApplyResult["outcome"],
  bridge: Pick<OrreryBridge, "daemonConnection">,
): string {
  return outcome === "restart-required" ? restartStep(bridge) : `Apply outcome: ${outcome}.`;
}

/** What a disabled Apply says once the saved revision was already handed to the daemon (#1210). */
const APPLIED_REASON: Record<Exclude<ConfigApplyResult["outcome"], "restart-required">, string> = {
  applied: "Already applied. Save a new revision to apply again.",
  unchanged: "Already applied: the daemon was already running this revision.",
  invalid: "The daemon refused this saved revision as invalid. Fix it and save a new revision before applying.",
  validated: "The daemon only validated this revision. Read current configuration before applying it.",
};
const busyPhase = (phase: EditorSnapshot["phase"]) => ["validating", "saving", "applying"].includes(phase);
const failure = (error: unknown): BridgeResult<never> => ({
  ok: false,
  error: {
    code: error instanceof ConfigurationRefusal ? error.code : "AGENT_TRANSPORT",
    message: "Configuration command refused or was not acknowledged. Draft retained.",
  },
});
/** Stable transient row keys move with rows, including nested collections; never domain IDs or indices. */
class RowIdentities {
  private next = 0;
  private rows = new Map<string, { path: DocumentPath; keys: string[] }>();
  key(path: DocumentPath, index: number): string {
    const name = JSON.stringify(path);
    let row = this.rows.get(name);
    if (!row) {
      row = { path: [...path], keys: [] };
      this.rows.set(name, row);
    }
    while (row.keys.length <= index) row.keys.push(`configuration-row-${++this.next}`);
    return row.keys[index]!;
  }
  edit(edit: EditIntent, value: unknown): void {
    const collectionPath = edit.kind === "remove" ? edit.path.slice(0, -1) : edit.path;
    const removed = edit.kind === "remove" ? edit.path.at(-1) : undefined;
    const collection = atPath(value, collectionPath);
    if ((edit.kind !== "insert" && edit.kind !== "move" && typeof removed !== "number") || !Array.isArray(collection)) {
      for (const [name, row] of this.rows) if (edit.path.every((p, i) => row.path[i] === p)) this.rows.delete(name);
      return;
    }
    collection.forEach((_, i) => this.key(collectionPath, i));
    const collectionName = JSON.stringify(collectionPath);
    const row = this.rows.get(collectionName) ?? { path: [...collectionPath], keys: [] };
    this.rows.set(collectionName, row);
    function remap(index: number): number | undefined {
      if (edit.kind === "insert") return index >= edit.index ? index + 1 : index;
      if (edit.kind === "move") {
        if (index === edit.from) return edit.to;
        if (edit.from < edit.to && index > edit.from && index <= edit.to) return index - 1;
        if (edit.to < edit.from && index >= edit.to && index < edit.from) return index + 1;
        return index;
      }
      return index === removed ? undefined : typeof removed === "number" && index > removed ? index - 1 : index;
    }
    const migrated = new Map<string, { path: DocumentPath; keys: string[] }>();
    for (const [name, child] of this.rows) {
      const offset = collectionPath.length;
      if (
        child.path.length > offset &&
        collectionPath.every((p, i) => child.path[i] === p) &&
        typeof child.path[offset] === "number"
      ) {
        const index = remap(child.path[offset]);
        if (index === undefined) continue;
        const path = [...child.path];
        path[offset] = index;
        migrated.set(JSON.stringify(path), { ...child, path });
      } else migrated.set(name, child);
    }
    this.rows = migrated;
    if (edit.kind === "insert") row.keys.splice(edit.index, 0, `configuration-row-${++this.next}`);
    else if (edit.kind === "move") row.keys.splice(edit.to, 0, row.keys.splice(edit.from, 1)[0]!);
    else row.keys.splice(removed as number, 1);
  }
}

export class ConfigurationStudio {
  private adapter: ConfigurationAdapter;
  private session: StructuredEditorSession;
  private listeners = new Set<() => void>();
  private rows = new RowIdentities();
  private stale = false;
  private targetOnly = false;
  private reading = false;
  private rawText: string | undefined;
  private rawSequence = 0;
  private rawState: EditorSnapshot = { phase: "editing", sequence: 0, edits: [], errors: [], changes: [] };
  private saved: { revision: string; generation: string } | undefined;
  /** The outcome of the last Apply of this saved revision, so a disabled Apply can say it already ran (#1210). */
  private lastApply: ConfigApplyResult["outcome"] | undefined;
  private reopen: ReopenBinding | undefined;
  private savedHooks: HookChanges | undefined;
  /**
   * What Save and apply came to (#1363), shown in place of the step's own message while the
   * editor still holds the state it left: one sentence for the whole act, never one per step.
   */
  private combined: { sequence: number; phase: EditorSnapshot["phase"]; message: string } | undefined;
  /**
   * The revision this window last wrote through its own reviewed (and, for a policy change,
   * confirmed) save. It outlives `saved`, which a reread clears, so an Apply the daemon never
   * answered can be recovered for exactly these bytes and no others (#1363).
   */
  private reviewedRevision: string | undefined;
  /** A recovery Apply of this window's own reviewed revision, in flight (see `savedNotActive`). */
  private applyingSaved = false;
  private reopenSequence = 0;
  private disposed = false;
  /**
   * The person's acceptance of the experimental warnings, bound to the exact review object it was
   * given for, its candidate revision and this editor's target (#1132). A new review, even of the
   * same draft sequence, a replaced editor or a changed target needs a fresh choice.
   */
  private warningsAccepted: { review: ConfigReview; revision: string; target: EditorTarget } | undefined;
  /** The project the app's own workspace was set up for, when this is that workspace's configuration (#2596). */
  private reopenTarget: { project: string } | undefined;
  /** Set while that is being read; a save waits for it, so it never starts with the warning still unknown. */
  private reopenTargetRead: Promise<void> | undefined;
  /** The person's choice to save, for this exact review, a change the app cannot reopen with. */
  private unreopenableAccepted: ConfigReview | undefined;
  mode: "form" | "raw" = "form";
  constructor(
    private data: ConfigGetResult,
    readonly target: EditorTarget,
    private bridge: OrreryBridge,
    private changedSource: () => void,
  ) {
    this.adapter = new ConfigurationAdapter(
      target,
      bridge,
      () => this.data,
      (action) => this.reason(action),
    );
    this.session = this.createSession();
  }
  /** What the review section says after an Apply returns `outcome` (#1358). */
  applyMessage(outcome: ConfigApplyResult["outcome"]): string {
    return applyOutcomeMessage(outcome, this.bridge);
  }
  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };
  private emit(): void {
    if (!this.disposed) for (const listener of this.listeners) listener();
  }
  dispose(): void {
    this.disposed = true;
    this.listeners.clear();
  }
  get source(): ConfigGetResult {
    return this.data;
  }
  get readable(): boolean {
    const connection = this.bridge.connection.read();
    return (
      sameEditorTarget(this.target, currentEditorTarget(this.bridge)) &&
      (connection.state !== "live" || Boolean(connection.methods?.includes("config.get")))
    );
  }
  get shape() {
    return richShape(this.data);
  }
  get state(): EditorSnapshot {
    const state = this.mode === "form" ? this.session.snapshot() : this.rawState;
    const combined = this.combined;
    return combined && combined.sequence === state.sequence && combined.phase === state.phase
      ? { ...state, message: combined.message }
      : state;
  }
  get dirty(): boolean {
    return this.session.snapshot().edits.length > 0 || this.rawText !== undefined;
  }
  get busy(): boolean {
    return this.reading || this.applyingSaved || busyPhase(this.state.phase);
  }
  get retained(): boolean {
    return this.dirty || this.busy || (this.stale && !this.targetOnly);
  }
  get frozen(): boolean {
    return this.stale;
  }
  get review(): ConfigReview | undefined {
    const held = this.adapter.reviewed;
    return this.state.phase === "reviewed" && held?.candidate.draftSequence === this.state.sequence ? held : undefined;
  }
  get privateCandidate(): string | undefined {
    return this.review ? this.adapter.privateText : undefined;
  }
  get raw(): string {
    return this.rawText ?? this.data.config.text;
  }
  get value(): unknown {
    return projectEdits(this.data.config.parsed ?? {}, this.session.snapshot().edits);
  }
  rowKey = (path: DocumentPath, index: number): string => this.rows.key(path, index);
  reason(action: "validate" | "save" | "apply"): string | undefined {
    if (this.disposed || !sameEditorTarget(this.target, currentEditorTarget(this.bridge)))
      return "This draft belongs to a previous daemon target.";
    if (this.stale)
      return "Read current configuration, then explicitly discard this retained draft before a new review.";
    const connection = this.bridge.connection.read();
    if (connection.state !== "live") return "Wait for the daemon connection before sending this action.";
    if (!connection.methods?.includes("config.get"))
      return "Current source authority is unavailable. Restore access before reviewing retained edits.";
    const method = action === "apply" ? "config.apply" : "config.set";
    if (!connection.methods?.includes(method) || (action === "apply" && !this.bridge.config.apply))
      return `This daemon does not offer ${method}.`;
    if (this.mode === "form" && !this.shape)
      return "Structured metadata is missing or unsupported. The authorized raw editor is available.";
    if (action === "save" && this.reopenTargetRead)
      return "Checking whether the app can still reopen this workspace with the change.";
    if (action === "apply") {
      if (!this.data.generation) return "Saved generation status is unavailable.";
      if (this.dirty) return "Save the reviewed draft before applying it.";
      // Nothing saved waits to be applied: say why, rather than asking for a save that already happened (#1210).
      if (!this.saved && this.savedNotActive) return undefined;
      if (!this.saved && this.pendingUnreviewed)
        return "A saved configuration this window did not review is waiting to be applied. Apply it where it was saved, or review a change here and choose Save and apply.";
      if (!this.saved)
        return this.lastApply === "restart-required"
          ? restartStep(this.bridge)
          : this.lastApply
            ? APPLIED_REASON[this.lastApply]
            : "Nothing saved is waiting to be applied.";
      if (
        !this.saved ||
        this.data.config.revision !== this.saved.revision ||
        this.data.generation?.activeGeneration !== this.saved.generation
      )
        return "Saved source or active generation changed. Read and review current state.";
    }
    return undefined;
  }
  private createSession(): StructuredEditorSession {
    return new StructuredEditorSession(this.target, this.data.config.revision, {
      lowering: {
        preservesComments: true,
        lower: async (candidate) => {
          try {
            await this.adapter.review(candidate);
            return { status: "ready", text: this.adapter.privateText! };
          } catch (error) {
            this.refused(error, false);
            throw error;
          }
        },
      },
      access: (action) => {
        const reason = this.reason(action);
        return reason ? { allowed: false, reason } : { allowed: true };
      },
      policyChange: () => this.adapter.policyChange(),
      safeErrors: (errors) =>
        safeConfigurationErrors(this.shape, [this.data.config.parsed, this.adapter.candidateParsed], errors),
      outcomeMessage: (outcome) => this.applyMessage(outcome),
      set: async (params) => {
        if (params.validateOnly) {
          try {
            const response = await this.adapter.validateText(params);
            if (!response.ok) this.refused(new ConfigurationRefusal(response.error.code), false);
            return response;
          } catch (error) {
            this.refused(error, false);
            throw error;
          }
        }
        try {
          const review = this.adapter.reviewed;
          if (
            !review ||
            params.text !== this.adapter.privateText ||
            params.expectedRevision !== review.candidate.expectedRevision
          )
            throw new Error("Private reviewed candidate changed.");
          const sequence = this.session.snapshot().sequence;
          const response = await this.adapter.save(review);
          if (sequence !== this.session.snapshot().sequence) this.stale = true;
          else this.acceptSaved(response);
          this.changedSource();
          return { ok: true, result: response };
        } catch (error) {
          this.refused(error, true);
          return failure(error);
        }
      },
      apply: async (params) => {
        try {
          await this.reopenSettled();
          const result = await this.adapter.apply(params, this.target);
          this.acceptApply(result);
          this.changedSource();
          return { ok: true, result };
        } catch (error) {
          this.refused(error, true);
          return failure(error);
        }
      },
    });
  }
  private refused(error: unknown, writing: boolean): void {
    if (
      (error instanceof ConfigurationRefusal && error.code === "CONFIG_STALE") ||
      (writing && !(error instanceof ConfigurationRefusal))
    )
      this.stale = true;
  }
  private acceptSaved(result: ConfigSetResult): void {
    // A later save that touches no hook leaves the last list up: those hooks still wait.
    this.savedHooks = hookChanges(this.data.config.parsed, result.document.parsed) ?? this.savedHooks;
    this.data = {
      ...this.data,
      config: result.document,
      ...(result.generation ? { generation: result.generation } : {}),
    };
    this.saved = result.generation
      ? { revision: result.document.revision, generation: result.generation.activeGeneration }
      : undefined;
    this.reviewedRevision = result.document.revision;
    this.lastApply = undefined;
    this.bindForReopening(result.document);
  }
  /** The hooks the reviewed candidate adds or changes (#1946). Saving it trusts none of them. */
  get reviewedHookChanges(): HookChanges | undefined {
    return this.review ? hookChanges(this.data.config.parsed, this.adapter.candidateParsed) : undefined;
  }
  /** The hooks this window's last hook-changing save added or changed, until dismissed (#1946). */
  get savedHookChanges(): HookChanges | undefined {
    return this.savedHooks;
  }
  dismissSavedHooks(): void {
    this.savedHooks = undefined;
    this.emit();
  }
  /** What keeping this workspace reopenable after the last save came to (#1192); undefined when nothing applied. */
  get reopenBinding(): ReopenBinding | undefined {
    return this.reopen;
  }
  /**
   * Starts keeping the workspace reopenable with the revision just saved, and shows that at once, before main has
   * said whether this save needs it: Apply waits for it (see `reopenSettled`), so a person who applies and quits
   * right after saving still quits with the bind settled, or with its refusal on screen.
   */
  private bindForReopening(document: { revision: string; path: string }): void {
    const bridge = this.bridge.firstRun;
    if (!bridge?.reviewConfiguration || !bridge.bindConfiguration) return;
    const sequence = ++this.reopenSequence;
    this.reopen = { state: "binding" };
    const settle = (result: ReopenBinding | undefined) => {
      if (this.disposed || sequence !== this.reopenSequence) return;
      this.reopen = result;
      this.emit();
    };
    this.reopenPending = bindSavedConfigurationForReopening(bridge, {
      revision: document.revision,
      path: document.path,
    }).then(settle, () =>
      settle({ state: "refused", reason: "Project setup did not answer, so it is unknown whether this was bound." }),
    );
  }
  private reopenPending: Promise<void> | undefined;
  /** Apply, and with it any restart guidance, only after the save's reopen binding has settled one way or the other. */
  private async reopenSettled(): Promise<void> {
    await this.reopenPending;
  }
  private acceptApply(result: ConfigApplyResult): void {
    this.data = { ...this.data, generation: result.status };
    this.saved = undefined;
    this.lastApply = result.outcome;
  }
  /**
   * Why a shown Apply is unavailable while a reread holds the editor. Validate, Save and Apply each move the
   * editor out of the saved phase, which hides Apply, so a read is the one busy state it is visible in.
   */
  get busyReason(): string | undefined {
    return this.reading ? "Reading the current configuration…" : undefined;
  }
  observe(data: ConfigGetResult, target: EditorTarget | undefined): void {
    if (!sameEditorTarget(target, this.target)) {
      this.freezeTarget();
      return;
    }
    if (data.config.revision !== this.data.config.revision && this.retained) {
      // A push may precede our acknowledgement. Only the exact retained candidate can
      // be our pending write; every other changed source freezes the old operation list.
      if (
        data.config.revision !== this.adapter.reviewed?.candidateRevision ||
        data.config.text !== this.adapter.privateText
      )
        this.stale = true;
    } else if (!this.retained) {
      const moved = data.config.revision !== this.data.config.revision;
      this.data = data;
      if (moved) {
        this.adapter.invalidate();
        this.session = this.createSession();
        this.rows = new RowIdentities();
      }
    }
    this.emit();
  }
  freezeTarget(): void {
    // A clean target change is replaced by ConnectionBoundary without a draft prompt.
    this.targetOnly = !this.retained;
    this.stale = true;
    this.session.setTarget({ workspaceId: "", instanceId: "", epoch: -1 });
    this.rawState = {
      ...this.rawState,
      phase: "blocked",
      message: "Target changed. Draft retained with its original workspace.",
    };
    this.emit();
  }
  editAccess(edits: readonly EditIntent[]): import("./structured-form/contracts.js").EditAccess {
    const reason = this.reason("validate");
    if (reason) return { allowed: false, reason };
    try {
      projectEdits(this.value, edits);
    } catch {
      return {
        allowed: false,
        reason: "This edit is unavailable in Form. Use the authorized raw editor for whole-document replacement.",
      };
    }
    return { allowed: true };
  }
  edit(edits: readonly EditIntent[]): void {
    if (!this.editAccess(edits).allowed || this.mode !== "form") return;
    this.combined = undefined;
    let value = this.value;
    // Validate the entire display projection before recording any partial edit batch.
    projectEdits(value, edits);
    if (!this.session.edit(edits)) return;
    for (const edit of edits) {
      this.rows.edit(edit, value);
      value = projectEdits(value, [edit]);
    }
    this.adapter.invalidate();
    this.saved = undefined;
    this.lastApply = undefined;
    this.emit();
  }
  editRaw(text: string): void {
    if (this.reason("validate") || this.mode !== "raw") return;
    this.rawText = text === this.data.config.text ? undefined : text;
    this.rawSequence++;
    this.adapter.invalidate();
    this.saved = undefined;
    this.lastApply = undefined;
    this.rawState = { phase: "editing", sequence: this.rawSequence, edits: [], errors: [], changes: [] };
    this.emit();
  }
  switchMode(mode: "form" | "raw", discard = false): boolean {
    if (mode === this.mode) return true;
    if (this.busy || (this.retained && !discard)) return false;
    if (discard) this.discard();
    this.mode = mode;
    this.emit();
    return true;
  }
  discard(): void {
    if (this.busy) return;
    this.warningsAccepted = undefined;
    this.rawText = undefined;
    this.rawSequence++;
    this.adapter.invalidate();
    this.saved = undefined;
    this.lastApply = undefined;
    this.rawState = { phase: "editing", sequence: this.rawSequence, edits: [], errors: [], changes: [] };
    this.session = this.createSession();
    this.rows = new RowIdentities();
    this.emit();
  }
  policyChange(): boolean {
    return this.adapter.policyChange();
  }
  /** The warnings of experimental flags the reviewed candidate turns on; each is accepted before saving. */
  experimentalWarnings(): FeatureFlag[] {
    return this.review ? this.adapter.experimentalWarnings() : [];
  }
  /**
   * What in the reviewed change would stop the app from reopening its own workspace (#2596). A configuration
   * that already could not be reopened is not held back again: the choice was made, or the file came that way.
   */
  reopenProblems(): readonly ReopenProblem[] {
    if (!this.review || !this.reopenTarget) return [];
    if (reopenProblems(this.data.config.parsed, this.reopenTarget).length > 0) return [];
    return reopenProblems(this.adapter.candidateParsed, this.reopenTarget);
  }
  reopenProblemsAccepted(): boolean {
    return this.review !== undefined && this.unreopenableAccepted === this.review;
  }
  acceptReopenProblems(accept: boolean): void {
    this.unreopenableAccepted = accept ? this.review : undefined;
    this.emit();
  }
  /** Read with each review: the workspace may have been set up or bound since the last one. */
  private readReopenTarget(): void {
    const setup = this.bridge.firstRun;
    if (!setup?.reviewConfiguration) return;
    const read = setup
      .status()
      .then(
        (status) => {
          // Unbound or unread, the saved configuration already needs Project setup, which says why.
          return status.ok &&
            status.result.state === "prepared" &&
            isWorkspaceConfig(this.data.config.path, status.result.workspace)
            ? { project: status.result.project }
            : undefined;
        },
        () => undefined,
      )
      .then((target) => {
        if (this.disposed || this.reopenTargetRead !== read) return;
        this.reopenTargetRead = undefined;
        this.reopenTarget = target;
        this.emit();
      });
    this.reopenTargetRead = read;
  }
  /** Whether the person accepted the warnings for the review being saved now, on this target. */
  experimentalWarningsAccepted(): boolean {
    const review = this.review;
    const accepted = this.warningsAccepted;
    return (
      review !== undefined &&
      accepted !== undefined &&
      accepted.review === review &&
      accepted.revision === review.candidateRevision &&
      sameEditorTarget(accepted.target, this.target) &&
      sameEditorTarget(review.candidate.target, this.target) &&
      sameEditorTarget(this.target, currentEditorTarget(this.bridge))
    );
  }
  /** Records (or withdraws) the person's acceptance for the current review only. */
  acceptExperimentalWarnings(accept: boolean): void {
    const review = this.review;
    this.warningsAccepted =
      accept && review ? { review, revision: review.candidateRevision, target: this.target } : undefined;
    this.emit();
  }
  async validate(): Promise<void> {
    if (this.busy || !this.dirty || this.reason("validate")) return;
    this.combined = undefined;
    this.readReopenTarget();
    if (this.mode === "form") {
      const pending = this.session.validate();
      this.emit();
      await pending;
      this.emit();
      await this.reopenTargetRead;
      return;
    }
    const sequence = this.rawSequence;
    const text = this.rawText!;
    this.rawState = { phase: "validating", sequence, edits: [], errors: [], changes: [] };
    this.emit();
    try {
      const review = await this.adapter.review(
        {
          target: this.target,
          document: "config",
          expectedRevision: this.data.config.revision,
          draftSequence: sequence,
          edits: [],
        },
        text,
      );
      if (sequence !== this.rawSequence || !sameEditorTarget(this.target, currentEditorTarget(this.bridge))) return;
      this.rawState = {
        ...this.rawState,
        phase: review.validation.length ? "blocked" : "reviewed",
        errors: safeConfigurationErrors(
          this.shape,
          [this.data.config.parsed, this.adapter.candidateParsed],
          review.validation,
          text,
        ),
        message: review.validation.length
          ? "Validation refused. Draft retained."
          : "Validated. Review the exact candidate before saving.",
      };
    } catch (error) {
      this.refused(error, false);
      if (sequence === this.rawSequence)
        this.rawState = { ...this.rawState, phase: "blocked", message: "Validation unavailable. Draft retained." };
    } finally {
      if (sequence === this.rawSequence && this.rawState.phase === "validating")
        this.rawState = { ...this.rawState, phase: "editing" };
      this.emit();
    }
    await this.reopenTargetRead;
  }
  async save(policyConfirmed = false): Promise<void> {
    const review = this.review;
    if (!review || this.busy || this.reason("save") || (this.adapter.policyChange() && !policyConfirmed)) return;
    if (this.experimentalWarnings().length > 0 && !this.experimentalWarningsAccepted()) return;
    if (this.reopenProblems().length > 0 && !this.reopenProblemsAccepted()) return;
    if (this.mode === "form") {
      if (policyConfirmed) this.session.confirmPolicy(this.state.sequence);
      const pending = this.session.save();
      this.emit();
      await pending;
      this.emit();
      return;
    }
    const sequence = this.rawSequence;
    this.rawState = { ...this.rawState, phase: "saving" };
    this.emit();
    try {
      const response = await this.adapter.save(review);
      if (sequence !== this.rawSequence) {
        this.stale = true;
        return;
      }
      this.acceptSaved(response);
      this.rawText = undefined;
      this.rawState = {
        ...this.rawState,
        phase: "saved",
        message: "Saved. Not active until it is applied.",
      };
      this.changedSource();
    } catch (error) {
      this.refused(error, true);
      this.rawState = {
        ...this.rawState,
        phase: "blocked",
        message: "Write refused or not acknowledged. Read current state; draft retained.",
      };
    } finally {
      if (sequence !== this.rawSequence)
        this.rawState = {
          ...this.rawState,
          phase: "blocked",
          message: "Earlier candidate saved. Newer raw edits retained; read and reconcile.",
        };
      this.emit();
    }
  }
  async apply(): Promise<void> {
    if (this.busy || this.reason("apply")) return;
    if (!this.saved) return this.applySaved();
    if (this.mode === "form") {
      const pending = this.session.apply();
      this.emit();
      await pending;
      this.emit();
      return;
    }
    const saved = this.saved;
    const sequence = this.rawSequence;
    this.rawState = { ...this.rawState, phase: "applying" };
    this.emit();
    try {
      await this.reopenSettled();
      const result = await this.adapter.apply(
        { expectedRevision: saved.revision, expectedGeneration: saved.generation },
        this.target,
      );
      const active = result.outcome === "applied" || result.outcome === "unchanged";
      this.acceptApply(result);
      if (sequence === this.rawSequence)
        this.rawState = {
          ...this.rawState,
          phase: active ? "active" : "saved",
          applyOutcome: result.outcome,
          errors: safeConfigurationErrors(this.shape, [this.data.config.parsed], result.validation.errors),
          message: this.applyMessage(result.outcome),
        };
      this.changedSource();
    } catch (error) {
      this.refused(error, true);
      this.rawState = {
        ...this.rawState,
        phase: "blocked",
        message: "Apply not acknowledged. Read current state before another action.",
      };
    } finally {
      this.emit();
    }
  }
  /**
   * Whether an Apply is waiting with nothing in this window to save (#1363): the saved file is
   * not the active one, as after an Apply the daemon did not answer and a reread, and the saved
   * file is the very revision this window reviewed and wrote. Apply then applies that revision
   * against the daemon's own active generation. A pending revision from anywhere else (another
   * window, a hand edit, `orrery config`) is never offered here: its bytes were not reviewed.
   */
  get savedNotActive(): boolean {
    return this.pendingSaved && this.reviewedRevision === this.data.config.revision;
  }
  /** A saved revision is waiting to be applied, but it is not one this window reviewed (#1363). */
  get pendingUnreviewed(): boolean {
    return this.pendingSaved && this.reviewedRevision !== this.data.config.revision;
  }
  private get pendingSaved(): boolean {
    const generation = this.data.generation;
    return (
      !this.saved &&
      !this.dirty &&
      !this.stale &&
      generation !== undefined &&
      generation.state === "pending" &&
      generation.savedRevision === this.data.config.revision
    );
  }
  /** Whether a separate Apply is offered: something saved is not active yet (#1363). */
  get applyPending(): boolean {
    return this.saved !== undefined || this.savedNotActive;
  }
  /**
   * Save and apply (#1363): the reviewed save, then the guarded apply of exactly what it wrote,
   * as one act with one closing message. The two calls stay separate underneath; a policy
   * change still needs its confirmation, and an apply that does not take effect says the
   * change is saved but not active, and what to do next.
   */
  async saveAndApply(policyConfirmed = false): Promise<void> {
    this.combined = undefined;
    await this.save(policyConfirmed);
    if (this.state.phase !== "saved") return;
    const note = (message: string) => {
      const state = this.mode === "form" ? this.session.snapshot() : this.rawState;
      this.combined = { sequence: state.sequence, phase: state.phase, message };
      this.emit();
    };
    if (!this.saved) {
      note(
        "Saved, but not active yet: this daemon reports no generation to apply it against. Read current configuration.",
      );
      return;
    }
    const blocked = this.reason("apply");
    if (blocked) {
      note(`Saved, but not active yet. ${blocked}`);
      return;
    }
    await this.apply();
    const after = this.mode === "form" ? this.session.snapshot() : this.rawState;
    if (after.phase === "active")
      note(
        after.applyOutcome === "unchanged"
          ? "Saved. The daemon was already running these values."
          : "Saved and applied. New launches use this configuration; runs already started keep theirs.",
      );
    else if (after.applyOutcome === "restart-required") note(restartStep(this.bridge));
    else if (after.applyOutcome === "invalid")
      note(
        "Saved, but not active: the daemon refused the saved configuration as invalid. Fix the reported fields, then Save and apply again.",
      );
    else if (after.applyOutcome === "validated")
      note(
        "Saved, but not active: the daemon only validated it. Read current configuration, then choose Apply saved configuration.",
      );
    else
      note(
        "Saved, but not active: the daemon did not confirm the apply. Read current configuration, then choose Apply saved configuration if it is still waiting.",
      );
  }
  /** Apply the saved revision the daemon reports as waiting, when this window holds no save of its own. */
  private async applySaved(): Promise<void> {
    const generation = this.data.generation;
    if (this.busy || !this.savedNotActive || !generation || this.reason("apply")) return;
    this.combined = undefined;
    this.applyingSaved = true;
    this.emit();
    let message: string;
    try {
      const result = await this.adapter.apply(
        { expectedRevision: this.data.config.revision, expectedGeneration: generation.activeGeneration },
        this.target,
      );
      this.acceptApply(result);
      message =
        result.outcome === "applied" || result.outcome === "unchanged"
          ? "Applied. New launches use the saved configuration."
          : this.applyMessage(result.outcome);
      this.changedSource();
    } catch (error) {
      this.refused(error, true);
      message = "Apply not acknowledged. Read current state before another action.";
    } finally {
      this.applyingSaved = false;
    }
    const state = this.mode === "form" ? this.session.snapshot() : this.rawState;
    this.combined = { sequence: state.sequence, phase: state.phase, message };
    this.emit();
  }
  /** Reread is inspection. Replacing an unresolved operation list requires explicit discard. */
  async readCurrent(discard = false): Promise<void> {
    if (this.busy || !sameEditorTarget(this.target, currentEditorTarget(this.bridge))) return;
    const sequence = this.state.sequence;
    const mode = this.mode;
    const retained = this.retained;
    this.reading = true;
    this.emit();
    try {
      const response = await this.adapter.read();
      // A discard decision applies only to the draft that existed when the read began.
      if (sequence !== this.state.sequence || mode !== this.mode) {
        this.stale = true;
        return;
      }
      if (retained && !discard) {
        if (mode === "form") {
          const reconciliation = reconcileConfigurationEdits(
            this.data.config.parsed ?? {},
            response.config.parsed ?? {},
            this.session.snapshot().edits,
          );
          if (
            reconciliation.conflicts.length === 0 &&
            this.session.reconcile(this.target, response.config.revision, reconciliation.edits)
          ) {
            this.data = response;
            this.stale = false;
            this.adapter.invalidate();
            this.saved = undefined;
            this.lastApply = undefined;
            this.rows = new RowIdentities();
            return;
          }
        }
        this.stale = true;
        return;
      }
      this.reading = false;
      this.stale = false;
      this.data = response;
      this.discard();
      this.changedSource();
    } catch {
      this.stale = true;
    } finally {
      this.reading = false;
      this.emit();
    }
  }
}
