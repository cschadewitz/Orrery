/** Actual Config route over the shared feed and merged #333 controls; one Save and apply after one review (#1363). */
import { Fragment, useCallback, useEffect, useId, useRef, useState, type JSX } from "react";
import type { ConfigDocument, ConfigGenerationStatus } from "@orrery/protocol";
import type { ConnectionState } from "@orrery/design";
import { useSurfaceDensity } from "../appearance-context.js";
import { useKeyboard } from "../keyboard-context.js";
import { scopeProps } from "../keyboard-map.js";
import { Button, ObjectHeader, StateView, Text, textClass } from "../ui/index.js";
import type { DocumentPath } from "../../../src/configuration-launch-contract.js";
import { ConnectionSource } from "../daemon-connection/source.js";
import { SURFACES } from "../chrome/surfaces.js";
import { useSidebarCollapsed } from "../chrome/use-breakpoints.js";
import { useConfig } from "./config-context.js";
import { sameEditorTarget } from "./configuration-adapter.js";
import { useConfigurationStudio } from "./configuration-studio-context.js";
import { StructuredForm } from "./structured-form/structured-form.js";
import { PRESENTATION } from "./structured-form/presentation.js";
import { pathLabel } from "./structured-form/collection-model.js";
import { RawView } from "./raw-view.js";
import { CapabilityPreview } from "./capability-preview-view.js";
import { PermissionsLinks } from "./permissions-links.js";
import { agentPermissionsUrl } from "../route-table.js";
import { PreferencesSection } from "./preferences-section.js";
import { RemotesSection } from "./remotes-section.js";
import { DevicesSection } from "../devices/devices-section.js";
import { DashboardSection } from "./dashboard-section.js";
import { HostAgentsSection } from "./host-agents-section.js";
import { HostRepositoriesSection } from "./host-repositories-section.js";
import { HostWorkflowsSection } from "./host-workflows-section.js";
import { StorageSection } from "./storage-section.js";
import { DaemonRestartOffer } from "./daemon-restart-offer.js";
import { JudgeSetup } from "./judge-setup.js";
import { HooksSection } from "../hooks/hooks-section.js";
import { ReviewedHooks, SavedHooks } from "../hooks/hooks-saved.js";
import { agentPolicies } from "./config-model.js";
import { ConfigDiagnostics } from "../diagnostics/diagnostics-section.js";
import { FirstRunSection } from "../first-run/first-run-section.js";
import type { ReopenBinding } from "../first-run/reopen-binding.js";
import { useTemplateStudio } from "../template-authoring/context.js";
import { configurationReferenceChoices } from "./reference-choices.js";

/** The saved source's generation state in words: the protocol's names are not for people (#1358). */
const GENERATION_STATE: Record<ConfigGenerationStatus["state"], string> = {
  active: "active",
  pending: "pending",
  "restart-required": "waiting for a daemon restart",
  invalid: "invalid",
};

export function ConfigurationStudioSurface({
  connection,
  open,
  openRequest,
  openForm,
  onOpen,
  onConnectAgent,
  showForm,
}: {
  connection: ConnectionState;
  /** Open an `orrery://` URL: an agent's permissions, which are edited on Agents (#1365). */
  onOpen?: (url: string) => void;
  open?: ConfigDocument;
  /** A new object per delivered link, so a repeated `orrery://config/permissions` lands again. */
  openRequest?: object;
  /** `orrery://config/settings` (#1365): the link means the settings form, not the YAML. */
  openForm?: boolean;
  /** "Connect an agent" (#1371), offered beside the agents list's add action. */
  onConnectAgent?: () => void;
  /** A link into the form (`orrery://config/agents/<id>`, #1369): a new value each navigation. */
  showForm?: object;
}): JSX.Element {
  useSurfaceDensity();
  const narrow = useSidebarCollapsed();
  const feed = useConfig();
  const studio = useConfigurationStudio();
  const templateStudio = useTemplateStudio().studio;
  const keyboard = useKeyboard();
  const [replace, setReplace] = useState<"form" | "raw">();
  const [privatePreview, setPrivatePreview] = useState(false);
  const [policyConfirmed, setPolicyConfirmed] = useState(false);
  const sequence = studio?.state.sequence;
  useEffect(() => {
    setPolicyConfirmed(false);
    setPrivatePreview(false);
  }, [sequence]);
  const switchMode = useCallback(
    (mode: "form" | "raw") => {
      if (studio && !studio.switchMode(mode)) setReplace(mode);
    },
    [studio],
  );
  useEffect(() => {
    if (open === "config") switchMode(openForm ? "form" : "raw");
    // A repeated identical link is a new request: it lands again.
  }, [open, openForm, openRequest, switchMode]);
  useEffect(() => {
    if (showForm !== undefined) switchMode("form");
  }, [showForm, switchMode]);
  const save = useRef(() => {
    void studio?.saveAndApply(policyConfirmed);
  });
  save.current = () => {
    void studio?.saveAndApply(policyConfirmed);
  };
  const reviewSection = useRef<HTMLElement>(null);
  const [details, setDetails] = useState(false);
  const detailsId = useId();
  // Every disabled state of Apply names its own reason, never a stale "save first" (#1210).
  const applyBlocked = studio ? (studio.busyReason ?? studio.reason("apply")) : undefined;
  const canSave = studio?.review !== undefined && !studio.busy && studio.reason("save") === undefined;
  // Turning on an experimental flag that carries a warning (the Claude Agent SDK route) needs the
  // person to accept it for this exact review; the studio holds that choice, bound to the review.
  const warnings = studio?.experimentalWarnings() ?? [];
  const risksAccepted = studio?.experimentalWarningsAccepted() ?? false;
  const reopenProblems = studio?.reopenProblems() ?? [];
  const reopenHeld = reopenProblems.length > 0 && !studio?.reopenProblemsAccepted();
  useEffect(() => {
    if (!canSave) return;
    return keyboard.register({
      scope: "config",
      key: "Mod+S",
      label: "Save and apply configuration",
      action: () => save.current(),
    });
  }, [canSave, keyboard]);
  const sourceAuthorized = studio?.readable ?? true;
  const data = sourceAuthorized
    ? (studio?.source ?? (feed.state.phase === "ready" ? feed.state.data : undefined))
    : undefined;
  // Sidecar notifications remain current while the config session retains its original base.
  const permissions =
    sourceAuthorized && feed.state.phase === "ready" && (!studio || sameEditorTarget(feed.state.target, studio.target))
      ? feed.state.data
      : data;
  const state = studio?.state;
  const review = studio?.review;
  const generation = data?.generation;
  // Setup done and a configuration to read: the form comes first and setup folds below it.
  const [done, setDone] = useState(false);
  const configured = done && data !== undefined;
  return (
    <div
      className="orrery-config"
      data-surface="config"
      data-config-layout={narrow ? "stacked" : "columns"}
      {...scopeProps("config")}
    >
      {window.orrery.daemonConnection && <ConnectionSource bridge={window.orrery.daemonConnection} />}
      <ObjectHeader
        crumbs={[{ type: "config", id: data?.config.path ?? "config", label: "Settings", current: true }]}
        actions={
          <div className="orrery-seg" role="group" aria-label="View">
            {/* Edit YAML is under the form's Advanced (#1362); Form is the way back from it. */}
            <button
              type="button"
              className={`orrery-seg__btn ${textClass("label")}`}
              aria-pressed={(studio?.mode ?? "form") === "form"}
              onClick={() => switchMode("form")}
            >
              Form
            </button>
          </div>
        }
      />
      <div className="orrery-config__body">
        {/* Keyed, so setup keeps its state as it moves below the form once a configuration is read (#1356). */}
        {!configured && <FirstRunSection key="first-run" onDone={setDone} />}
        {/* Not drawn while this build cannot collect diagnostics: a setting that does nothing is noise (#1356). */}
        <ConfigDiagnostics key="diagnostics" />
        <Fragment key="view">
          {!sourceAuthorized ? (
            <StateView
              kind="disconnected"
              title="Configuration source withheld"
              body="Source authority or daemon target changed. Retained edits remain private until access is restored and current state is reviewed."
            />
          ) : !data ? (
            feed.state.phase === "error" ? (
              <StateView
                kind="error"
                title="Read configuration"
                body="The daemon could not provide the configuration. Read current state before editing."
                action={{ label: "Read current configuration", onClick: feed.reload }}
              />
            ) : (
              <StateView kind="loading" title="Read configuration" />
            )
          ) : !studio ? (
            <StateView
              kind="disconnected"
              title="Waiting for an authoritative daemon target"
              body="Editor actions remain unavailable until workspace and instance identity are known."
            />
          ) : (
            <>
              {replace && (
                <section aria-label="Replace configuration draft">
                  <Text style="body">
                    Switching to {replace === "raw" ? "Edit YAML" : "Form"} replaces the unsaved draft. Keep editing or
                    explicitly discard it.
                  </Text>
                  <Button
                    disabled={studio.busy}
                    onClick={() => {
                      if (studio.switchMode(replace, true)) setReplace(undefined);
                    }}
                  >
                    Discard draft and switch
                  </Button>
                  <Button onClick={() => setReplace(undefined)}>Keep editing</Button>
                </section>
              )}
              {connection !== "live" && (
                <Text style="caption">Last-known configuration. Wait for the connection before sending changes.</Text>
              )}
              {studio.mode === "form" ? (
                studio.shape ? (
                  <StructuredForm
                    shape={studio.shape}
                    value={studio.value}
                    path={[]}
                    label="Configuration"
                    errors={state?.errors ?? []}
                    access={(edits) => studio.editAccess(edits)}
                    onEdit={(edits) => studio.edit(edits)}
                    rowKey={studio.rowKey}
                    referenceChoices={(path) =>
                      configurationReferenceChoices(studio.value, templateStudio?.adapter.current, path)
                    }
                    onShowRaw={() => switchMode("raw")}
                    {...(onOpen
                      ? { onOpenPermissions: (agentId: string) => onOpen(agentPermissionsUrl(agentId)) }
                      : {})}
                    presentation={PRESENTATION}
                    spelling=""
                    {...(onConnectAgent
                      ? {
                          addAction: (path: DocumentPath) =>
                            path.length === 1 && path[0] === "agents" ? (
                              <Button onClick={onConnectAgent}>Connect an agent</Button>
                            ) : null,
                        }
                      : {})}
                  />
                ) : (
                  <StateView
                    kind="empty"
                    title="Structured metadata unavailable"
                    body="Use the authorized raw editor; values are not inferred from the legacy schema."
                    action={{ label: "Edit YAML", onClick: () => switchMode("raw") }}
                  />
                )
              ) : (
                <RawView
                  path={data.config.path}
                  text={studio.raw}
                  label="orrery.config.yaml"
                  autoFocus={open === "config" && !openForm}
                  {...(!studio.reason("validate") ? { onChange: (text: string) => studio.editRaw(text) } : {})}
                />
              )}
              {state && (
                <section
                  ref={reviewSection}
                  tabIndex={-1}
                  aria-label="Configuration review and activation"
                  className="orrery-config__section"
                >
                  {studio.reopenBinding && <ReopenBindingNotice binding={studio.reopenBinding} />}
                  {state.message && (
                    <Text style="body">
                      {state.message}
                      {studio.reopenBinding?.state === "refused" && state.applyOutcome !== undefined
                        ? " The saved configuration is not bound for reopening, so a restart will not open this workspace until it is."
                        : ""}
                    </Text>
                  )}
                  {state.errors.length > 0 && (
                    <ul>
                      {state.errors.map((error, index) => (
                        <li key={index}>
                          <Text style="caption">
                            {error.path.length ? `${pathLabel(error.path)}: ` : ""}
                            {error.message}
                          </Text>
                        </li>
                      ))}
                    </ul>
                  )}
                  {/* The hooks the last save added or changed, to review and trust (#1946). */}
                  {!review && studio.savedHookChanges && (
                    <SavedHooks
                      changes={studio.savedHookChanges}
                      active={generation?.state === "active"}
                      onDismiss={() => {
                        studio.dismissSavedHooks();
                        reviewSection.current?.focus();
                      }}
                    />
                  )}
                  {review && (
                    <>
                      <Text style="heading" as="h2">
                        Review configuration changes
                      </Text>
                      <Text style="caption">
                        Save and apply writes exactly what was reviewed here, then makes it active for new launches.
                      </Text>
                      <ul>
                        {review.changes.map((change, index) => (
                          <li key={index}>
                            <Text style="mono-id">{change.path.length ? pathLabel(change.path) : "Configuration"}</Text>{" "}
                            <Text style="caption">{change.kind}</Text>
                          </li>
                        ))}
                      </ul>
                      {!review.changes.length && (
                        <Text style="caption">Parsed values are unchanged; review the private source formatting.</Text>
                      )}
                      {studio.reviewedHookChanges && <ReviewedHooks changes={studio.reviewedHookChanges} />}
                      {review.capabilities && <CapabilityPreview agents={review.capabilities} />}
                      <Button onClick={() => setPrivatePreview((current) => !current)}>Review private YAML</Button>
                      {privatePreview && (
                        <RawView
                          path={data.config.path}
                          text={studio.privateCandidate ?? ""}
                          label="Reviewed configuration candidate"
                        />
                      )}
                      {studio.policyChange() && (
                        <label className={textClass("caption")}>
                          <input
                            type="checkbox"
                            checked={policyConfirmed}
                            onChange={(event) => setPolicyConfirmed(event.target.checked)}
                          />
                          Confirm the reviewed permission-policy changes
                        </label>
                      )}
                      {warnings.length > 0 && (
                        <div role="group" aria-label="Experimental features this change turns on">
                          {warnings.map((flag) => (
                            <Text key={flag.name} as="p" style="body">
                              <Text style="mono-id">{flag.name}</Text> is experimental. {flag.warning}
                            </Text>
                          ))}
                          <label className={textClass("caption")}>
                            <input
                              type="checkbox"
                              checked={risksAccepted}
                              onChange={(event) => studio.acceptExperimentalWarnings(event.target.checked)}
                            />
                            I understand, and turn {warnings.length === 1 ? "it" : "them"} on at my own risk
                          </label>
                        </div>
                      )}
                      {reopenProblems.length > 0 && (
                        <div role="group" aria-label="This change stops the app from reopening this workspace">
                          <Text as="p" style="body">
                            The app cannot reopen this workspace with this change.{" "}
                            {reopenProblems.map((problem) => problem.message).join(" ")} After you quit, it opens again
                            only once the change is undone in the configuration file by hand.
                          </Text>
                          <label className={textClass("caption")}>
                            <input
                              type="checkbox"
                              checked={!reopenHeld}
                              onChange={(event) => studio.acceptReopenProblems(event.target.checked)}
                            />
                            I understand, and save it anyway
                          </label>
                        </div>
                      )}
                    </>
                  )}
                  {studio.dirty && (
                    <div
                      className={`orrery-draftbar ${textClass("caption")}`}
                      role="group"
                      aria-label="Unsaved configuration changes"
                    >
                      <Text style="caption">Draft retained in this window</Text>
                      <Button
                        disabled={studio.busy || !!studio.reason("validate")}
                        {...(studio.reason("validate") ? { disabledReason: studio.reason("validate")! } : {})}
                        onClick={() => {
                          void studio.validate();
                        }}
                      >
                        Validate and review
                      </Button>
                      <Button
                        tone="primary"
                        disabled={
                          !canSave ||
                          (!!review && studio.policyChange() && !policyConfirmed) ||
                          (warnings.length > 0 && !risksAccepted) ||
                          reopenHeld
                        }
                        disabledReason={
                          studio.reason("save") ??
                          (review && studio.policyChange() && !policyConfirmed
                            ? "Confirm the reviewed permission-policy changes first."
                            : canSave && warnings.length > 0 && !risksAccepted
                              ? "Accept the experimental feature warning before saving."
                              : canSave && reopenHeld
                                ? "Undo the change that stops this workspace from reopening, or accept it, before saving."
                                : "Validate and review this draft first.")
                        }
                        onClick={() => {
                          void studio.saveAndApply(policyConfirmed);
                        }}
                      >
                        Save and apply
                      </Button>
                      <Button disabled={studio.busy} onClick={() => studio.discard()}>
                        Discard draft
                      </Button>
                    </div>
                  )}
                  {/* Only when something saved is not active yet: Save and apply did both otherwise (#1363). */}
                  {studio.applyPending && !studio.dirty && (
                    <Button
                      disabled={applyBlocked !== undefined}
                      {...(applyBlocked ? { disabledReason: applyBlocked } : {})}
                      onClick={() => {
                        void studio.apply();
                      }}
                    >
                      Apply saved configuration
                    </Button>
                  )}
                  {/* Saved elsewhere and not active: this window offers no Apply for bytes it did not review. */}
                  {studio.pendingUnreviewed && <Text style="caption">{studio.reason("apply")}</Text>}
                  <Button
                    disabled={studio.busy}
                    onClick={() => {
                      void studio.readCurrent();
                    }}
                  >
                    Read current configuration
                  </Button>
                  {studio.frozen && (
                    <>
                      <Text style="caption">
                        Overlapping edits and raw replacements stay retained. Reading reconciles independent form edits
                        and requires a fresh review; it never retries a write.
                      </Text>
                      <Button
                        disabled={studio.busy}
                        onClick={() => {
                          void studio.readCurrent(true);
                        }}
                      >
                        Discard draft and load current revision
                      </Button>
                    </>
                  )}
                  {/* Revision and generation ids are for diagnosis, folded under Details (#1363). */}
                  <Button
                    tone="ghost"
                    size="sm"
                    className="orrery-config__disclosure"
                    aria-expanded={details}
                    aria-controls={detailsId}
                    onClick={() => setDetails((was) => !was)}
                  >
                    {details ? "Hide details" : "Details"}
                  </Button>
                  <div id={detailsId} hidden={!details}>
                    {details &&
                      (generation ? (
                        <>
                          <Text style="caption">
                            Saved configuration: {GENERATION_STATE[generation.state]}. Runs already started keep the
                            configuration they were admitted with.
                          </Text>
                          <Text style="mono-id">Saved revision: {generation.savedRevision}</Text>
                          <Text style="mono-id">Active generation: {generation.activeGeneration}</Text>
                        </>
                      ) : (
                        <Text style="caption">
                          Active generation status is unavailable. Saving never claims activation.
                        </Text>
                      ))}
                  </div>
                </section>
              )}
              {/* Restart daemon now, while an applied change waits for a restart (#1368). */}
              <DaemonRestartOffer generation={generation} />
            </>
          )}
        </Fragment>
        {configured && <FirstRunSection key="first-run" collapsed onDone={setDone} />}
        <Fragment key="settings">
          {permissions && (
            <>
              {/* Edited on Agents › Permissions (#1365); here, where they are and a link there. */}
              <PermissionsLinks
                policies={agentPolicies(permissions.effective)}
                {...(onOpen ? { onOpen: (agentId: string) => onOpen(agentPermissionsUrl(agentId)) } : {})}
              />
              <PermissionsFile
                path={permissions.permissions.path}
                text={permissions.permissions.text}
                open={open === "permissions"}
                request={openRequest}
              />
            </>
          )}
          {/* Where the plain-language rule judge's setup stands (#701); offered only by a daemon that lists it. */}
          <JudgeSetup />
          {/* Hooks (#1946, experimental flag `hooks`); offered only by a daemon that lists hooks.list. */}
          <HooksSection />
          {/* Delegation remotes this daemon enrolls (#1206); offered only by a daemon that lists them. */}
          <RemotesSection />
          {/* Phones paired with this daemon (#472); only from a daemon with the mobile-companion flag on. */}
          <DevicesSection />
          {/* The daemon's browser dashboard and its waiting sign-ins (#2018); only while the daemon lists dashboard.status. */}
          <DashboardSection />
          {/* Agents installed on this managed server (#1235); only while connected to its profile. */}
          <HostAgentsSection />
          {/* Repositories pushed to this managed server (#1235); only while connected to its profile. */}
          <HostRepositoriesSection />
          {/* This computer's workflows, to copy to this managed server (#1235); only while connected to its profile. */}
          <HostWorkflowsSection />
          <StorageSection />
          <PreferencesSection surfaces={SURFACES.map((surface) => ({ id: surface.id, label: surface.label }))} />
        </Fragment>
      </div>
    </div>
  );
}

/**
 * The permissions file as it is on disk, read-only, folded until asked for (#1356): the policy
 * list above already says what it grants. `orrery://config/permissions` opens it and focuses it.
 */
function PermissionsFile({
  path,
  text,
  open,
  request,
}: {
  path: string;
  text: string;
  open: boolean;
  /** The link that asked for it; a repeat opens it again after the person folded it. */
  request?: object | undefined;
}): JSX.Element {
  const [shown, setShown] = useState(open);
  const id = useId();
  useEffect(() => {
    if (open) setShown(true);
  }, [open, request]);
  return (
    <section className="orrery-config__section" aria-label="Permissions file">
      <Button
        tone="ghost"
        size="sm"
        className="orrery-config__disclosure"
        aria-expanded={shown}
        aria-controls={id}
        onClick={() => setShown((was) => !was)}
      >
        {shown ? "Hide orrery.permissions.json" : "Show orrery.permissions.json"}
      </Button>
      <div id={id} hidden={!shown}>
        {shown && <RawView path={path} text={text} label="orrery.permissions.json" autoFocus={open} />}
      </div>
    </section>
  );
}

/** Whether this workspace still reopens after the save (#1192). A refusal says what to do before quitting. */
function ReopenBindingNotice({ binding }: { binding: ReopenBinding }): JSX.Element {
  return (
    <div role="status" data-reopen-binding={binding.state}>
      <Text style="caption" as="p">
        {binding.state === "binding"
          ? "Binding the saved configuration so this workspace reopens with it. Apply waits for this."
          : binding.state === "bound"
            ? "Saved configuration bound for reopening. The app starts this workspace with it next time."
            : `Saved, but not bound for reopening: ${binding.reason} Before quitting, open Dedicated project setup below and choose Review saved configuration for reopening, then bind it.`}
      </Text>
    </div>
  );
}
