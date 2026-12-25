/**
 * "Connect an agent" (#1371): four steps from nothing to a card that says the agent is ready.
 *
 * 1. **Choose** a documented agent (`src/agent-presets.ts`, tied to `docs/agents/connect.md` by a
 *    test), or another command.
 * 2. **Install and sign in.** The command is looked for where the daemon runs (`agents.detect`,
 *    #1370), or on this computer when the daemon does not offer that, without running it; the
 *    install and sign-in commands are the agent's own, shown to copy. The app installs nothing.
 *    Where the agent offers a device-code sign-in (Codex, Copilot CLI), the app can run it here
 *    (#1372): it shows the code and opens the agent's page, and the agent keeps the credential.
 * 3. **Roles and model.**
 * 4. **Save and test.** One button writes the entry through Config's validate, save and apply
 *    (`connect-agent-model.ts`), restarts the daemon when the change needs it (#1368), and runs
 *    Test connection (#1361).
 *
 * Nothing is written before step 4's button, so leaving at any earlier point writes nothing. A
 * failed test keeps the entry and says what to do next. A daemon restart remounts the app, so the
 * test still owed is handed to the next mount (`connect-resume.ts`).
 */
import { useCallback, useEffect, useMemo, useRef, useState, type JSX } from "react";
import { stringify } from "yaml";
import {
  AGENT_DETECT_PRESETS,
  AGENT_DETECT_PRESET_IDS,
  type AgentDetectPreset,
  type AgentsDetectResult,
} from "@orrery/protocol";
import {
  AGENT_PRESETS,
  agentChoiceProblems,
  deviceSignInProblems,
  agentEntry,
  agentPreset,
  type AgentPreset,
  type AgentPresetKind,
} from "../../../src/agent-presets.js";
import type { DaemonRestartState } from "../../../src/daemon-restart-contract.js";
import { ADMITTING_NOTE } from "../config/daemon-restart-offer.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { resumeOn } from "../chrome/resume-surface.js";
import { useConfigurationStudio } from "../config/configuration-studio-context.js";
import { Button, ConfigField, Text, counted, textClass } from "../ui/index.js";
import { commitAgentEntry, stageAgentEntry, writeBlocked } from "./connect-agent-model.js";
import { rememberConnect, takeConnect, type PendingConnect } from "./connect-resume.js";
import type { AgentsFeed } from "./use-agents.js";

const STEPS = ["Choose", "Install and sign in", "Roles and model", "Save and test"] as const;

/** Where the flow is once the entry has been handed to Config. */
type Outcome =
  | { phase: "working"; label: string }
  | { phase: "policy" }
  | { phase: "refused"; message: string; draft?: boolean }
  | { phase: "restart-confirm"; state: DaemonRestartState }
  | { phase: "restart-manual"; message: string; command?: string }
  | { phase: "test"; agentId: string; label: string };

export interface ConnectAgentPanelProps {
  feed: AgentsFeed;
  live: boolean;
  onClose: () => void;
  /** Opens an `orrery://` URL: the failed test's "Edit in Config". */
  onOpen?: (url: string) => void;
  /** A test owed after a restart, taken by the Agents surface on mount. */
  resumed?: PendingConnect;
}

/** Which daemon connection the app is on; it changes when a restart reconnects. */
function connectionEpoch(): number | undefined {
  return window.orrery.daemonConnection?.read().epoch;
}

const COPILOT_WINDOWS_INSTALL =
  "npm.cmd install --prefix (Join-Path (Join-Path $env:LOCALAPPDATA 'orrery-agents/copilot-cli') '1.0.114') --ignore-scripts @github/copilot-win32-x64@1.0.114";
const COPILOT_WINDOWS_GUIDE = "https://github.com/cschadewitz/Orrery/blob/main/docs/agents/copilot-cli.md#windows-x64";
const COPILOT_PLATFORM_GUIDE = "https://github.com/cschadewitz/Orrery/blob/main/docs/agents/copilot-cli.md";

export function ConnectAgentPanel({ feed, live, onClose, onOpen, resumed }: ConnectAgentPanelProps): JSX.Element {
  const studio = useConfigurationStudio();
  const announce = useAnnounce();
  const [step, setStep] = useState(resumed ? 3 : 0);
  const [kind, setKind] = useState<AgentPresetKind>("claude");
  const preset = agentPreset(kind);
  const agents = feed.state.phase === "ready" ? feed.state.agents : [];
  const takenIds = useMemo(() => agents.map((agent) => agent.id), [agents]);
  /* The id the person typed; until then, the preset's own id or the first free one after it. */
  const [typedId, setId] = useState<string | undefined>(undefined);
  const id = typedId ?? freeId(preset.agentId, takenIds);
  const [name, setName] = useState(preset.name);
  const [command, setCommand] = useState(preset.command);
  const [values, setValues] = useState<Record<string, string>>({});
  const [roles, setRoles] = useState<readonly string[]>(preset.roles);
  const [newRole, setNewRole] = useState("");
  const [model, setModel] = useState("");
  const [lookup, setLookup] = useState<Lookup | undefined>(undefined);
  const copilotMissing = preset.kind === "copilot" && lookup !== "checking" && lookup?.state !== "found";
  const windowsCopilot = copilotMissing && windowsX64AgentHost(lookup);
  /* Whether the program the command adapts (Claude Code for its ACP adapter) is on this computer,
     looked for only after the adapter was not found there. */
  const [adapted, setAdapted] = useState<boolean | undefined>(undefined);
  /* The newest look-up. One that settles after the command changed (typed, or replaced by
     choosing another agent) or after a newer one started says nothing about the command now in
     the field, and is dropped. */
  const lookupFor = useRef(0);
  const forgetLookup = () => {
    lookupFor.current++;
    setLookup(undefined);
    setAdapted(undefined);
  };
  const [anyway, setAnyway] = useState(false);
  const [outcome, setOutcome] = useState<Outcome | undefined>(
    resumed ? { phase: "test", agentId: resumed.agentId, label: resumed.label } : undefined,
  );
  /* The entry staged in Config while the person confirms a policy change. Leaving discards it,
     so "cancel writes nothing" holds at that point too. */
  const staged = useRef(false);
  useEffect(
    () => () => {
      if (staged.current) studio?.discard();
    },
    [studio],
  );

  const choose = (next: AgentPresetKind) => {
    const chosen = agentPreset(next);
    setKind(next);
    setId(undefined);
    setName(chosen.name);
    setCommand(chosen.command);
    setValues({});
    setRoles(chosen.roles);
    forgetLookup();
    setAnyway(false);
  };

  const choices = { id, name, command, values, roles, defaultModel: model };
  const problems = agentChoiceProblems(preset, choices, takenIds);
  const entry = agentEntry(preset, choices);
  const blocked = writeBlocked(studio) ?? (live ? undefined : "The daemon is not connected.");

  const check = useCallback(async () => {
    const isCopilot = preset.kind === "copilot";
    const isDefaultCopilot = isCopilot && command.trim() === preset.command;
    const daemonCopilot = isCopilot ? lookupPlace("copilot") : undefined;
    const where = isDefaultCopilot
      ? daemonCopilot
      : (lookupPlace(daemonPreset(command.trim())) ?? (isCopilot ? daemonCopilot : undefined));
    const request = ++lookupFor.current;
    setAdapted(undefined);
    if (!where || (command.trim() === "" && !isCopilot)) return setLookup(undefined);
    setLookup("checking");
    const settle = (next: Lookup) => {
      if (request === lookupFor.current) setLookup(next);
    };
    let found: Lookup;
    try {
      if (isCopilot && !isDefaultCopilot) {
        let host: AgentsDetectResult["host"] | undefined;
        if (daemonCopilot?.on === "daemon") {
          try {
            const hostLookup = await lookUp(daemonCopilot, "copilot");
            if (hostLookup !== "checking" && hostLookup.state !== "error" && "host" in hostLookup)
              host = hostLookup.host;
          } catch {
            // Host details are helpful for setup guidance, but do not verify the entered path.
          }
        }
        if (!daemonPathIsKnownLocal()) {
          found = {
            state: "unverified",
            where: daemonCopilot?.on === "daemon" ? daemonCopilot : where,
            ...(host ? { host } : {}),
          };
        } else {
          const local = await lookUp({ on: "computer" }, command.trim());
          found = local === "checking" || local.state === "error" ? local : { ...local, ...(host ? { host } : {}) };
        }
      } else {
        found = await lookUp(where, command.trim());
      }
    } catch {
      found = { state: "error", message: "The app could not look for the command." };
    }
    settle(found);
    /* Only on this computer (the app's own look-up answers for no other machine), and only for
       the preset's own adapter command: the install below cannot put the adapter at a path or
       wrapper the person typed, so for those the line about the command is all that is said. */
    const program = preset.adapterFor;
    if (!program || command.trim() !== preset.command || where?.on !== "computer") return;
    if (found === "checking" || found.state !== "missing") return;
    try {
      const other = await lookUp(where, program.command);
      if (request === lookupFor.current && other !== "checking" && other.state !== "error")
        setAdapted(other.state === "found");
    } catch {
      /* Says nothing either way; the line stays as it was. */
    }
  }, [command, preset]);
  useEffect(() => {
    if (
      step === 1 &&
      lookup === undefined &&
      (command.trim() !== "" || preset.kind === "copilot") &&
      lookupPlace(preset.kind === "copilot" ? "copilot" : daemonPreset(command.trim()))
    )
      void check();
  }, [step, lookup, command, check]);

  /* Not found, or not runnable here. A look-up that failed is neither: it says nothing about the
     command, so it neither blocks saving nor shows the install command as if it were missing. */
  const missing = lookup !== undefined && lookup !== "checking" && lookup.state !== "found" && lookup.state !== "error";

  const test = useCallback(
    (agentId: string, label: string) => {
      setOutcome({ phase: "test", agentId, label });
      announce(`Testing ${label}.`);
    },
    [announce],
  );

  /** After an apply that needs the daemon to start again. */
  const restart = useCallback(
    async (agentId: string, label: string, confirmation?: string) => {
      const bridge = window.orrery.daemonRestart;
      const now = bridge?.read();
      if (!bridge || !now || now.phase === "unavailable")
        return setOutcome({
          phase: "restart-manual",
          message: "Saved and applied. Restart the daemon to load it, then test the connection.",
        });
      if (now.phase === "external")
        return setOutcome({
          phase: "restart-manual",
          message:
            "Saved and applied. This daemon was not started by the app: restart it to load the agent, then test the connection.",
          ...(now.command ? { command: now.command } : {}),
        });
      setOutcome({ phase: "working", label: "Restarting the daemon" });
      // The reconnect remounts the app: land back on Agents, with the test owed handed over.
      rememberConnect({ agentId, label });
      resumeOn("agents");
      const before = connectionEpoch();
      const result = await bridge.restart(confirmation);
      const state = result.ok ? result.result : undefined;
      if (state?.phase === "restarted") {
        /* The restart reconnected to a new daemon, so the app remounts onto Agents (now, or
           already) and that mount runs the test: taking it here would leave it nothing. The
           answer can arrive before the remount does. Only when the connection did not change
           does this panel stay, and run the test itself. */
        if (connectionEpoch() === before && takeConnect(agentId)) test(agentId, label);
        return;
      }
      rememberConnect(undefined);
      resumeOn(undefined);
      if (state?.phase === "confirm") return setOutcome({ phase: "restart-confirm", state });
      setOutcome({
        phase: "restart-manual",
        message: `Saved and applied, but the daemon did not restart: ${result.ok ? (result.result.message ?? result.result.phase) : result.error.message}`,
        ...(state?.command ? { command: state.command } : {}),
      });
    },
    [test],
  );

  const finish = useCallback(
    async (policyConfirmed: boolean) => {
      if (!studio) return;
      const label = (entry.name as string | undefined) ?? (entry.id as string);
      const agentId = entry.id as string;
      setOutcome({ phase: "working", label: "Saving" });
      const committed = await commitAgentEntry(studio, policyConfirmed);
      staged.current = false;
      if (committed.kind === "refused")
        return setOutcome({ phase: "refused", message: committed.message, draft: committed.draft });
      if (committed.kind === "saved") return setOutcome({ phase: "refused", message: committed.message });
      if (committed.outcome === "restart-required") return restart(agentId, label);
      if (committed.outcome === "applied" || committed.outcome === "unchanged") return test(agentId, label);
      setOutcome({
        phase: "refused",
        message:
          committed.outcome === "invalid"
            ? "Saved, but the daemon refused the saved configuration as invalid. Fix it in Settings."
            : "Saved, but the daemon only validated it. Apply it from Settings.",
      });
    },
    [studio, entry, restart, test],
  );

  const save = async () => {
    if (!studio || blocked || problems.length) return;
    setOutcome({ phase: "working", label: "Validating" });
    const stage = await stageAgentEntry(studio, entry);
    if (stage.kind === "refused") return setOutcome({ phase: "refused", message: stage.message });
    if (stage.kind === "policy") {
      staged.current = true;
      return setOutcome({ phase: "policy" });
    }
    await finish(false);
  };

  const cancelPolicy = () => {
    studio?.discard();
    staged.current = false;
    setOutcome(undefined);
  };

  /* The test, once the daemon lists the agent: right after an apply that took effect, or on the
     mount after a restart. One call, however often this renders. */
  const asked = useRef<string | undefined>(undefined);
  const testing = outcome?.phase === "test" ? outcome : undefined;
  const listed = testing !== undefined && agents.some((agent) => agent.id === testing.agentId);
  useEffect(() => {
    if (!testing || !listed || !live || asked.current === testing.agentId) return;
    asked.current = testing.agentId;
    feed.testAgent(testing.agentId);
  }, [testing, listed, live, feed]);
  /* A daemon that took the change without a restart need not push the new agent: the list is
     read again once before the panel says the daemon does not have it. */
  const [reread, setReread] = useState<string | undefined>(undefined);
  const ready = feed.state.phase === "ready";
  useEffect(() => {
    if (!testing || listed || !live || !ready || reread === testing.agentId) return;
    setReread(testing.agentId);
    feed.reload();
  }, [testing, listed, live, ready, reread, feed]);
  const unlisted = testing !== undefined && ready && live && !listed && reread === testing.agentId;

  const busy = outcome?.phase === "working";
  /* The choices stay on screen while they can still change: before saving, while a policy
     change waits for its confirmation, and after a refusal. Once saved, the outcome is the view. */
  const showSteps = !outcome || outcome.phase === "policy" || outcome.phase === "refused";
  const done = outcome?.phase === "test";

  return (
    <aside className="orrery-connect" aria-label="Connect an agent">
      <div className="orrery-connect__head">
        <Text style="heading" as="h2">
          Connect an agent
        </Text>
        <span className="orrery-spacer" />
        <Button
          size="sm"
          tone="ghost"
          onClick={onClose}
          disabled={busy}
          {...(busy ? { disabledReason: "Wait for this step to finish" } : {})}
        >
          {done ? "Close" : "Cancel"}
        </Button>
      </div>
      <ol className={`orrery-connect__steps ${textClass("caption")}`} aria-label="Steps">
        {STEPS.map((label, at) => (
          <li
            key={label}
            {...(at === step ? { "aria-current": "step" as const } : {})}
            className={at === step ? "orrery-connect__step--current" : undefined}
          >
            {at + 1}. {label}
          </li>
        ))}
      </ol>

      {showSteps && (
        <>
          {step === 0 && (
            <fieldset className="orrery-connect__section">
              <legend className={textClass("label-strong")}>Which agent?</legend>
              {AGENT_PRESETS.map((choice) => (
                <label key={choice.kind} className="orrery-connect__choice">
                  <input
                    type="radio"
                    name="connect-agent-kind"
                    checked={kind === choice.kind}
                    onChange={() => choose(choice.kind)}
                  />
                  <span>
                    <Text style="body-strong">{choice.label}</Text>
                    <Text style="caption" as="span" className="orrery-connect__note">
                      {" "}
                      {choice.summary}
                    </Text>
                  </span>
                </label>
              ))}
            </fieldset>
          )}

          {step === 1 && (
            <div className="orrery-connect__section">
              {preset.caution && (
                <Text style="caption" as="p" className="orrery-connect__caution" role="note">
                  {preset.caution}
                </Text>
              )}
              <ConfigField label="Agent id" path="agents[].id" help="How workflows and the Agents surface name it.">
                {(control) => <Input {...control} value={id} onChange={setId} />}
              </ConfigField>
              {kind === "custom" && (
                <ConfigField label="Name" path="agents[].name" help="Optional. Shown instead of the id.">
                  {(control) => <Input {...control} value={name} onChange={setName} />}
                </ConfigField>
              )}
              <ConfigField label="Command" path="agents[].command" help={preset.commandHelp}>
                {(control) => (
                  <Input
                    {...control}
                    value={command}
                    onChange={(next) => {
                      setCommand(next);
                      forgetLookup();
                      setAnyway(false);
                    }}
                  />
                )}
              </ConfigField>
              <LookupLine
                lookup={lookup}
                command={command.trim()}
                copilot={preset.kind === "copilot"}
                onRecheck={() => void check()}
              />
              {preset.adapterFor && adapted !== undefined && (
                <Text style="caption" as="p" className="orrery-connect__note" role="status">
                  {adapted
                    ? `${preset.adapterFor.label} itself is installed here (${preset.adapterFor.command} was found). Only its adapter, ${command.trim()}, is missing: install it below.`
                    : `${preset.adapterFor.label} (${preset.adapterFor.command}) was not found here either. Install it as well as the adapter.`}
                </Text>
              )}
              {windowsCopilot && (
                <>
                  <CommandLine
                    label="Install the pinned Windows build"
                    text={COPILOT_WINDOWS_INSTALL}
                    note="Run in PowerShell on the machine where the agent runs. Then enter its copilot.exe path and a private profile path on that machine."
                  />
                  <Text style="caption" as="p" className="orrery-connect__note">
                    Follow the{" "}
                    <a href={COPILOT_WINDOWS_GUIDE} target="_blank" rel="noreferrer">
                      Windows x64 setup guide
                    </a>{" "}
                    to verify the executable and profile.
                  </Text>
                </>
              )}
              {preset.install &&
                preset.kind !== "copilot" &&
                lookup !== "checking" &&
                lookup?.state !== "found" &&
                (preset.adapterFor && command.trim() !== preset.command ? (
                  /* The install puts the adapter on PATH under its own name; it cannot fill a
                     path or wrapper the person typed, so that command is theirs to check. */
                  <Text style="caption" as="p" className="orrery-connect__note">
                    Check that {command.trim() || "the command"} is the right path or wrapper, or put back{" "}
                    {preset.command} to see how to install the adapter.
                  </Text>
                ) : (
                  <CommandLine label="Install it yourself" text={preset.install} note={preset.installNote} />
                ))}
              {copilotMissing && !windowsCopilot && (
                <Text style="caption" as="p" className="orrery-connect__note">
                  Install Copilot CLI on the machine where the agent runs. Follow the{" "}
                  <a href={COPILOT_PLATFORM_GUIDE} target="_blank" rel="noreferrer">
                    Copilot CLI platform guide
                  </a>{" "}
                  for that machine platform.
                </Text>
              )}
              {preset.kind !== "copilot" && !preset.install && (
                <Text style="caption" as="p" className="orrery-connect__note">
                  Install it by following the setup steps in {preset.docs}; it is not one command.
                </Text>
              )}
              {preset.fields.map((field) => (
                <ConfigField
                  key={field.key}
                  label={field.label}
                  path={fieldPath(field.key, preset)}
                  help={field.required ? field.help : `${field.help} Optional.`}
                >
                  {(control) => (
                    <Input
                      {...control}
                      value={values[field.key] ?? ""}
                      placeholder={field.placeholder}
                      onChange={(next) => setValues((was) => ({ ...was, [field.key]: next }))}
                    />
                  )}
                </ConfigField>
              ))}
              {preset.deviceSignIn && window.orrery.agentConnect?.signIn && (
                /* Keyed by what it signs in: changing the agent, the command or a field ends a
                   sign-in started for the old ones. */
                <DeviceSignIn
                  key={`${kind} ${command} ${JSON.stringify(values)}`}
                  preset={preset}
                  command={command}
                  values={values}
                />
              )}
              {preset.signIn && (
                <CommandLine
                  label={
                    preset.deviceSignIn && window.orrery.agentConnect?.signIn
                      ? "Or sign in yourself"
                      : "Then sign in yourself"
                  }
                  text={preset.signIn(command, values)}
                />
              )}
            </div>
          )}

          {step === 2 && (
            <div className="orrery-connect__section">
              <fieldset className="orrery-connect__section">
                <legend className={textClass("label-strong")}>Roles</legend>
                <Text style="caption" as="p" className="orrery-connect__note">
                  A workflow step that asks for a role gets an agent that fills it.
                </Text>
                {knownRoles(preset, agents, roles).map((role) => (
                  <label key={role} className="orrery-connect__choice">
                    <input
                      type="checkbox"
                      checked={roles.includes(role)}
                      onChange={(event) =>
                        setRoles((was) => (event.target.checked ? [...was, role] : was.filter((r) => r !== role)))
                      }
                    />
                    <Text style="mono-body">{role}</Text>
                  </label>
                ))}
                <div className="orrery-connect__row">
                  <Input aria-label="Add a role" value={newRole} placeholder="Add a role" onChange={setNewRole} />
                  <Button
                    size="sm"
                    disabled={newRole.trim() === "" || roles.includes(newRole.trim())}
                    onClick={() => {
                      setRoles((was) => [...was, newRole.trim()]);
                      setNewRole("");
                    }}
                  >
                    Add
                  </Button>
                </div>
              </fieldset>
              <ConfigField
                label="Default model"
                path="agents[].defaultModel"
                help="Optional. The agent's own model id; left empty, the agent chooses."
              >
                {(control) => <Input {...control} value={model} onChange={setModel} />}
              </ConfigField>
            </div>
          )}

          {step === 3 && !resumed && (
            <div className="orrery-connect__section">
              <Text style="label-strong" as="p">
                This is added under agents: in the configuration
              </Text>
              <pre className={`orrery-connect__entry ${textClass("mono-body")}`}>{stringify([entry]).trimEnd()}</pre>
              {problems.length > 0 && (
                <ul className={`orrery-connect__problems ${textClass("caption")}`}>
                  {problems.map((problem) => (
                    <li key={problem}>{problem}</li>
                  ))}
                </ul>
              )}
              {missing && (
                <label className="orrery-connect__choice">
                  <input type="checkbox" checked={anyway} onChange={(event) => setAnyway(event.target.checked)} />
                  <Text style="caption">
                    {typeof lookup === "object" && lookup.state === "unverified"
                      ? "This custom path could not be verified on the machine where the agent runs. Save it anyway and verify it there before testing."
                      : typeof lookup === "object" && "where" in lookup && lookup.where.on === "daemon"
                        ? "The command was not found where the daemon runs. Save it anyway (I will install it before testing)."
                        : "The command was not found on this computer. Save it anyway (the daemon runs elsewhere, or I will install it before testing)."}
                  </Text>
                </label>
              )}
              {blocked && (
                <Text style="caption" as="p" className="orrery-connect__caution" role="note">
                  Connecting is unavailable: {blocked}
                </Text>
              )}
            </div>
          )}
        </>
      )}
      {outcome && (
        <OutcomeView
          outcome={outcome}
          feed={feed}
          unlisted={unlisted}
          onOpen={onOpen}
          onRetry={(o) => restartOrTest(o)}
        />
      )}
      {outcome?.phase === "policy" && (
        <div className="orrery-connect__row">
          <Button tone="primary" onClick={() => void finish(true)}>
            Confirm the permission change and save
          </Button>
          <Button tone="ghost" onClick={cancelPolicy}>
            Do not save
          </Button>
        </div>
      )}
      {outcome?.phase === "restart-confirm" && testingTarget(entry) && (
        <div className="orrery-connect__row">
          <Button
            tone="danger"
            onClick={() => void restart(entry.id as string, labelOf(entry), outcome.state.confirmation)}
          >
            Restart anyway
          </Button>
          <Button
            tone="ghost"
            onClick={() =>
              setOutcome({
                phase: "restart-manual",
                message: "Saved and applied. Restart the daemon when the work is done, then test the connection.",
              })
            }
          >
            Not now
          </Button>
        </div>
      )}

      {!outcome && (
        <div className="orrery-connect__row">
          {step > 0 && (
            <Button tone="ghost" onClick={() => setStep(step - 1)}>
              Back
            </Button>
          )}
          <span className="orrery-spacer" />
          {step < 3 ? (
            <Button tone="primary" onClick={() => setStep(step + 1)}>
              Next
            </Button>
          ) : (
            <Button
              tone="primary"
              disabled={Boolean(blocked) || problems.length > 0 || (missing && !anyway)}
              {...(blocked
                ? { disabledReason: blocked }
                : problems.length
                  ? { disabledReason: problems[0]! }
                  : missing && !anyway
                    ? { disabledReason: "The command was not found. Install it, recheck, or confirm saving anyway." }
                    : {})}
              onClick={() => void save()}
            >
              Save and test
            </Button>
          )}
        </div>
      )}
    </aside>
  );

  function restartOrTest(o: Outcome): void {
    if (o.phase === "restart-manual") test(entry.id as string, labelOf(entry));
    else if (o.phase === "test") {
      asked.current = undefined;
      setOutcome({ ...o });
    } else if (o.phase === "refused") setOutcome(undefined);
  }
}

/**
 * What looking for the command came to: the answer and where it was looked for, a look-up in
 * flight, or a failed look-up.
 */
type Lookup =
  | ({ state: "found"; path?: string } & { where: LookupPlace; host?: AgentsDetectResult["host"] })
  | ({ state: "missing" | "unavailable" | "architecture" | "unverified" } & {
      where: LookupPlace;
      host?: AgentsDetectResult["host"];
    })
  | "checking"
  | { state: "error"; message: string };

/**
 * Where to look (#1370): the daemon's own machine when it answers `agents.detect` and the
 * command is a preset's default, since that is where the agent would run. The daemon looks only
 * for presets and configured agents, never a path the app names, so any other command is looked
 * for on this computer through the app's own look-up, and the line says so.
 */
type LookupPlace = { on: "daemon"; preset: AgentDetectPreset } | { on: "computer" };
function daemonPreset(command: string): AgentDetectPreset | undefined {
  return AGENT_DETECT_PRESET_IDS.find((preset) => AGENT_DETECT_PRESETS[preset] === command);
}
function lookupPlace(preset: AgentDetectPreset | undefined): LookupPlace | undefined {
  if (preset && window.orrery.agents.detect && window.orrery.connection.read().methods?.includes("agents.detect"))
    return { on: "daemon", preset };
  return window.orrery.agentConnect ? { on: "computer" } : undefined;
}
async function lookUp(where: LookupPlace, command: string): Promise<Lookup> {
  if (where.on === "daemon") {
    const result = await window.orrery.agents.detect!({ presets: [where.preset] });
    if (!result.ok) return { state: "error", message: result.error.message };
    const found = result.result.commands.find((entry) => entry.preset === where.preset);
    if (!found) return { state: "error", message: "The daemon did not answer for this command." };
    return { state: found.state === "remote" ? "unavailable" : found.state, where, host: result.result.host };
  }
  const result = await window.orrery.agentConnect!.detect({ command });
  return result.ok ? { ...result.result, where } : { state: "error", message: result.error.message };
}

function windowsX64AgentHost(lookup: Lookup | undefined): boolean {
  return (
    lookup !== undefined &&
    lookup !== "checking" &&
    "host" in lookup &&
    lookup.host?.platform === "win32" &&
    lookup.host.arch === "x64"
  );
}

function daemonPathIsKnownLocal(): boolean {
  const target = window.orrery.daemonConnection?.read();
  return Boolean(
    target &&
    !target.profile &&
    !target.environmentOverride &&
    (target.source === "bundled" || target.source === "development"),
  );
}

function labelOf(entry: Record<string, unknown>): string {
  return (entry.name as string | undefined) ?? (entry.id as string);
}
const testingTarget = (entry: Record<string, unknown>): boolean => typeof entry.id === "string";

/** The first free id from the preset's: `claude`, then `claude-2`, … */
function freeId(base: string, taken: readonly string[]): string {
  if (!taken.includes(base)) return base;
  for (let n = 2; ; n++) if (!taken.includes(`${base}-${n}`)) return `${base}-${n}`;
}

/** Where a field lands in the entry, as Config's form names the key. */
function fieldPath(key: string, preset: AgentPreset): string {
  if (key === "config") return "agents[].args";
  if (key === "args") return "agents[].args";
  if (key === "profileRoot") return "agents[].env";
  return preset.kind === "custom" ? `agents[].${key}` : `agents[].env.${key}`;
}

/** The roles to offer: the preset's, those other agents fill, and any added here. */
function knownRoles(preset: AgentPreset, agents: readonly { roles?: readonly string[] }[], chosen: readonly string[]) {
  return [...new Set([...preset.roles, ...agents.flatMap((agent) => agent.roles ?? []), ...chosen])];
}

function Input({
  value,
  onChange,
  ...rest
}: {
  value: string;
  onChange: (value: string) => void;
  id?: string;
  placeholder?: string | undefined;
  "aria-label"?: string;
  "aria-describedby"?: string;
  "aria-invalid"?: true;
}): JSX.Element {
  const { placeholder, ...attributes } = rest;
  return (
    <input
      {...attributes}
      {...(placeholder ? { placeholder } : {})}
      className={`orrery-input ${textClass("mono-body")}`}
      spellCheck={false}
      autoComplete="off"
      value={value}
      onChange={(event) => onChange(event.target.value)}
    />
  );
}

function LookupLine({
  lookup,
  command,
  copilot,
  onRecheck,
}: {
  lookup: Lookup | undefined;
  command: string;
  copilot: boolean;
  onRecheck: () => void;
}): JSX.Element | null {
  const place = lookupPlace(copilot ? "copilot" : daemonPreset(command));
  if (!place) return null;
  const where = lookup !== undefined && lookup !== "checking" && "where" in lookup ? lookup.where : place;
  const here = where.on === "daemon" ? "where the daemon runs" : "on this computer";
  const machine = where.on === "daemon" ? "the daemon's machine" : "this computer";
  const text =
    lookup === undefined
      ? "Not looked for yet."
      : lookup === "checking"
        ? `Looking for it ${here}…`
        : lookup.state === "error"
          ? `Could not look for it: ${lookup.message} Recheck to try again.`
          : lookup.state === "found"
            ? lookup.path
              ? `Found at ${lookup.path}`
              : `Found ${here}.`
            : lookup.state === "architecture"
              ? `Found ${here}, but built for another processor.`
              : lookup.state === "unverified"
                ? "Cannot check this custom path on the daemon. Verify it on the machine where the agent runs."
                : lookup.state === "unavailable"
                  ? `Found something there, but not a file ${machine} can run.`
                  : `Not found ${here}.`;
  return (
    <div className="orrery-connect__row" role="status">
      <Text
        style="caption"
        className={
          lookup !== undefined && lookup !== "checking" && lookup.state !== "found"
            ? "orrery-connect__caution"
            : "orrery-connect__note"
        }
      >
        {text}
      </Text>
      <span className="orrery-spacer" />
      <Button size="sm" tone="ghost" disabled={lookup === "checking"} onClick={onRecheck}>
        {lookup === undefined ? "Look for it" : "Recheck"}
      </Button>
    </div>
  );
}

type SignIn =
  | { phase: "idle" }
  | { phase: "waiting"; attempt?: string; host?: string; code?: string }
  | { phase: "done" }
  | { phase: "failed"; message: string };

/**
 * The agent's own device-code sign-in, run by the app (#1372): its code to enter, its page to
 * open, and Cancel, which stops the agent's process. Leaving the step, or changing what it signs
 * in, cancels it as well. Nothing about it is kept once it ends.
 */
function DeviceSignIn({
  preset,
  command,
  values,
}: {
  preset: AgentPreset;
  command: string;
  values: Readonly<Record<string, string>>;
}): JSX.Element | null {
  const bridge = window.orrery.agentConnect;
  const [state, setState] = useState<SignIn>({ phase: "idle" });
  /* The newest start: a sign-in cancelled or replaced answers too, and is not shown. */
  const run = useRef(0);
  const waiting = useRef(false);
  const { kind, label } = preset;
  useEffect(
    () =>
      bridge?.onSignInPrompt?.((prompt) => {
        if (prompt.agent !== kind) return;
        setState((was) =>
          was.phase === "waiting"
            ? {
                phase: "waiting",
                attempt: prompt.attempt,
                ...(prompt.host ? { host: prompt.host } : {}),
                ...(prompt.code ? { code: prompt.code } : {}),
              }
            : was,
        );
      }),
    [bridge, kind],
  );
  useEffect(
    () => () => {
      run.current++;
      if (waiting.current) void bridge?.cancelSignIn?.(kind);
    },
    [bridge, kind],
  );
  if (!bridge?.signIn) return null;
  // The same checks main makes before it starts anything.
  // What only the sign-in needs (Codex: its home and executable, optional for the launch) is said.
  const needs = deviceSignInProblems(preset, values);
  const problems = [...agentChoiceProblems(preset, { id: preset.agentId, command, values, roles: [] }, []), ...needs];

  const start = async () => {
    const mine = ++run.current;
    waiting.current = true;
    setState({ phase: "waiting" });
    let next: SignIn;
    try {
      const result = await bridge.signIn!({ kind, command: command.trim(), values });
      next = result.ok ? { phase: "done" } : { phase: "failed", message: result.error.message };
    } catch {
      next = { phase: "failed", message: `${label} was not signed in. Try again.` };
    }
    if (mine !== run.current) return;
    waiting.current = false;
    setState(next);
  };
  const cancel = () => {
    run.current++;
    waiting.current = false;
    void bridge.cancelSignIn?.(kind);
    setState({ phase: "idle" });
  };
  const open = async (attempt: string) => {
    const result = await bridge.openSignIn?.(kind, attempt);
    if (result && !result.ok) setState({ phase: "failed", message: result.error.message });
  };

  return (
    <div className="orrery-connect__command" role="group" aria-label={`Sign in to ${label}`}>
      {state.phase === "waiting" ? (
        <>
          <div className="orrery-connect__row">
            <Text style="label-strong">Sign in to {label}</Text>
            <span className="orrery-spacer" />
            <Button size="sm" tone="ghost" onClick={cancel}>
              Cancel sign-in
            </Button>
          </div>
          {state.code ? (
            <>
              <Text style="caption" as="p" className="orrery-connect__note">
                Enter this code on the sign-in page:
              </Text>
              <div className="orrery-connect__row">
                <Text style="mono-body" className="orrery-connect__code" aria-label="Sign-in code">
                  {state.code}
                </Text>
                <Button
                  size="sm"
                  tone="ghost"
                  onClick={() => void navigator.clipboard?.writeText(state.code!)}
                  aria-label="Copy the sign-in code"
                >
                  Copy
                </Button>
              </div>
            </>
          ) : (
            <Text style="caption" as="p" className="orrery-connect__note" role="status">
              Starting {label}&apos;s sign-in…
            </Text>
          )}
          {state.attempt && state.host && (
            <div className="orrery-connect__row">
              <Button size="sm" onClick={() => void open(state.attempt!)}>
                Open sign-in page
              </Button>
              <Text style="caption" className="orrery-connect__note">
                {state.host}
              </Text>
            </div>
          )}
          {state.code && (
            <Text style="caption" as="p" className="orrery-connect__note" role="status">
              Waiting for you to approve it in your browser.
            </Text>
          )}
        </>
      ) : (
        <>
          <div className="orrery-connect__row">
            <Text style="label-strong">Sign in from here</Text>
            <span className="orrery-spacer" />
            <Button
              size="sm"
              disabled={problems.length > 0}
              {...(problems.length ? { title: problems.join(" ") } : {})}
              onClick={() => void start()}
            >
              {state.phase === "done"
                ? "Sign in again"
                : state.phase === "failed"
                  ? "Try again"
                  : `Sign in to ${label}`}
            </Button>
          </div>
          {state.phase === "done" && (
            <Text style="caption" as="p" className="orrery-connect__ok" role="status">
              {label} is signed in. Save and test checks the connection.
            </Text>
          )}
          {state.phase === "failed" && (
            <Text style="caption" as="p" className="orrery-connect__caution" role="status">
              {state.message}
            </Text>
          )}
          {state.phase === "idle" && (
            <Text style="caption" as="p" className="orrery-connect__note">
              Runs {label}&apos;s own sign-in on this computer and shows its code. {label} keeps what it signs in with;
              the app stores none of it.
            </Text>
          )}
          {state.phase === "idle" && needs.length > 0 && (
            <Text style="caption" as="p" className="orrery-connect__note">
              {needs.join(" ")}
            </Text>
          )}
        </>
      )}
    </div>
  );
}

function CommandLine({ label, text, note }: { label: string; text: string; note?: string | undefined }): JSX.Element {
  return (
    <div className="orrery-connect__command">
      <div className="orrery-connect__row">
        <Text style="label-strong">{label}</Text>
        <span className="orrery-spacer" />
        <Button
          size="sm"
          tone="ghost"
          onClick={() => void navigator.clipboard?.writeText(text)}
          aria-label={`Copy: ${label}`}
        >
          Copy
        </Button>
      </div>
      <pre className={`orrery-connect__entry ${textClass("mono-body")}`}>{text}</pre>
      {note && (
        <Text style="caption" as="p" className="orrery-connect__note">
          {note}
        </Text>
      )}
    </div>
  );
}

function OutcomeView({
  outcome,
  feed,
  unlisted,
  onOpen,
  onRetry,
}: {
  outcome: Outcome;
  feed: AgentsFeed;
  /** The daemon's agent list is read and does not have the agent being tested. */
  unlisted: boolean;
  onOpen: ((url: string) => void) | undefined;
  onRetry: (outcome: Outcome) => void;
}): JSX.Element | null {
  const editInConfig = onOpen && (
    <Button size="sm" tone="ghost" onClick={() => onOpen("orrery://config")}>
      Edit in Settings
    </Button>
  );
  switch (outcome.phase) {
    case "working":
      return (
        <Text style="body" as="p" role="status">
          {outcome.label}…
        </Text>
      );
    case "policy":
      return (
        <Text style="body" as="p" role="status">
          This agent's profile brings permission rules of its own. Saving changes the permission policy, so confirm it
          first.
        </Text>
      );
    case "refused":
      return (
        <div className="orrery-connect__section" role="alert">
          <Text style="body" as="p" className="orrery-connect__caution">
            {outcome.message}
          </Text>
          <div className="orrery-connect__row">
            <Button size="sm" onClick={() => onRetry(outcome)}>
              Back to the entry
            </Button>
            {outcome.draft && editInConfig}
          </div>
        </div>
      );
    case "restart-confirm": {
      const work = outcome.state.work ?? [];
      return (
        <div className="orrery-connect__section" role="status">
          <Text style="body" as="p">
            Saved and applied. Restarting the daemon to load it would interrupt {counted(work.length, "item")}:
          </Text>
          <ul className={textClass("caption")}>
            {work.slice(0, 10).map((item) => (
              <li key={item.id}>{item.kind === "run" ? `Run: ${item.label}` : `Ask: ${item.label}`}</li>
            ))}
          </ul>
          {outcome.state.admitting && (
            <Text style="body" as="p">
              {ADMITTING_NOTE}
            </Text>
          )}
        </div>
      );
    }
    case "restart-manual":
      return (
        <div className="orrery-connect__section" role="status">
          <Text style="body" as="p">
            {outcome.message}
          </Text>
          {outcome.command && (
            <pre className={`orrery-connect__entry ${textClass("mono-body")}`}>{outcome.command}</pre>
          )}
          <div className="orrery-connect__row">
            <Button size="sm" onClick={() => onRetry(outcome)}>
              Test connection
            </Button>
          </div>
        </div>
      );
    case "test": {
      if (unlisted)
        return (
          <div className="orrery-connect__section" role="alert">
            <Text style="body" as="p" className="orrery-connect__caution">
              The daemon does not list {outcome.label} yet. It loads a new agent when it starts again: restart it, then
              test the connection from the agent's card.
            </Text>
            {editInConfig}
          </div>
        );
      const report = feed.tests.get(outcome.agentId);
      const running = feed.testing.has(outcome.agentId) || report === undefined;
      if (running)
        return (
          <Text style="body" as="p" role="status">
            Testing {outcome.label}…
          </Text>
        );
      if (report.outcome === "ok")
        return (
          <Text style="body" as="p" role="status" className="orrery-connect__ok">
            {outcome.label} is connected and ready
            {report.roundTripMs === undefined ? "." : ` (answered in ${report.roundTripMs} ms).`}
          </Text>
        );
      if (report.outcome === "not-started")
        return (
          <Text style="body" as="p" role="status">
            Saved. {outcome.label} uses a secret, which a connection test cannot deliver, so it was not started. Its
            first run is its test.
          </Text>
        );
      return (
        <div className="orrery-connect__section" role="alert">
          <Text style="body" as="p" className="orrery-connect__caution">
            Saved, but the test failed: {report.error.message} The entry is kept. Check the install and sign-in, then
            retry, or edit it in Settings.
          </Text>
          <div className="orrery-connect__row">
            <Button size="sm" onClick={() => onRetry(outcome)}>
              Retry test
            </Button>
            {editInConfig}
          </div>
        </div>
      );
    }
  }
}
