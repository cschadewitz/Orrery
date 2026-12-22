/** Explicit model discovery for one configured agent (#2260). Refresh never edits Settings. */
import { useLayoutEffect, useRef, useState, type JSX } from "react";
import type { AgentModelView } from "@orrery/protocol";
import { useConfigurationStudio } from "../config/configuration-studio-context.js";
import type { EditIntent } from "../config/structured-form/contracts.js";
import { isObject } from "../config/structured-form/collection-model.js";
import { Button, Text, textClass, counted, focusAfterLeaving } from "../ui/index.js";
import { commitAgentEntry, writeBlocked } from "./connect-agent-model.js";
import { useAnnounce } from "../a11y/announce-context.js";

type Model = AgentModelView & { description?: string };
type Selection = { models: Model[]; defaultModel: string };

function configured(value: unknown, agentId: string) {
  if (!isObject(value) || !Array.isArray(value.agents)) return;
  const index = value.agents.findIndex((a) => isObject(a) && a.id === agentId);
  const agent: unknown = value.agents[index];
  if (!isObject(agent)) return;
  const models: Model[] = Array.isArray(agent.models)
    ? agent.models.filter((m): m is Model => isObject(m) && typeof m.id === "string" && typeof m.name === "string")
    : [];
  return { index, models, defaultModel: typeof agent.defaultModel === "string" ? agent.defaultModel : "" };
}

export function AgentModelsPanel({ agentId, onClose }: { agentId: string; onClose: () => void }): JSX.Element {
  const studio = useConfigurationStudio();
  const announce = useAnnounce();
  const saved = configured(studio?.source.config.parsed, agentId);
  const [draft, setDraft] = useState<{ base: string; selection: Selection }>();
  const [offers, setOffers] = useState<AgentModelView[]>([]);
  const [manual, setManual] = useState("");
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const current = draft?.selection ?? saved ?? { models: [], defaultModel: "" };
  const signature = JSON.stringify(saved);
  const stale = draft && draft.base !== signature;
  const blocked = stale
    ? "This agent changed in Settings. Reopen Models to review the latest choices."
    : writeBlocked(studio);
  const choices = new Map(offers.map((m) => [m.id, m]));
  for (const m of [...(saved?.models ?? []), ...current.models]) if (!choices.has(m.id)) choices.set(m.id, m);
  const choiceKeys = [...choices.keys()];
  const section = useRef<HTMLElement>(null);
  const choicesFieldset = useRef<HTMLFieldSetElement>(null);
  const manualInput = useRef<HTMLInputElement>(null);
  const drawnChoices = useRef(choiceKeys);
  const leftHoldingFocus = useRef<string | undefined>(undefined);
  const change = (selection: Selection) => {
    setDraft({ base: draft?.base ?? signature, selection });
    setMessage("");
  };
  function toggle(model: Model, enabled: boolean) {
    change({
      models: enabled ? [...current.models, model] : current.models.filter((m) => m.id !== model.id),
      defaultModel: !enabled && model.id === current.defaultModel ? "" : current.defaultModel,
    });
  }
  /* A manually added, unsaved choice leaves this list when unchecked. */
  useLayoutEffect(() => {
    const before = drawnChoices.current;
    drawnChoices.current = choiceKeys;
    const gone = leftHoldingFocus.current;
    leftHoldingFocus.current = undefined;
    if (gone === undefined || choiceKeys.includes(gone)) return;
    if (document.activeElement !== null && document.activeElement !== document.body) return;
    const at = focusAfterLeaving(before, choiceKeys, gone);
    const checkboxes = choicesFieldset.current?.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
    const neighbor = at === undefined ? null : (checkboxes?.item(at) ?? null);
    (neighbor ?? manualInput.current ?? section.current)?.focus();
  }, [choiceKeys]);
  function report(text: string) {
    setMessage(text);
    announce(text);
  }
  async function refresh() {
    const ping = window.orrery.agents.ping;
    if (!ping) return;
    setBusy(true);
    try {
      const reply = await ping({ agentId, includeModels: true });
      if (!reply.ok) return report(reply.error.message);
      const result = reply.result;
      if (!result.ok) return report(result.error?.message ?? "Model refresh failed.");
      if (result.agent.id !== agentId) return report("The daemon answered for a different agent.");
      if (!result.models) return report("This daemon does not report models. Enter a model ID manually.");
      if (!result.models.length) {
        setOffers([]);
        return report("The agent offered no models. You can still enter a model ID.");
      }
      setOffers(result.models);
      report(`Received ${counted(result.models.length, "model")}.`);
    } catch {
      report("Could not refresh models. Check the connection and try again.");
    } finally {
      setBusy(false);
    }
  }
  async function save() {
    if (!studio || !saved || !draft || blocked) return;
    if (studio.mode !== "form" && !studio.switchMode("form")) return report("Open Settings to edit these models.");
    const path = ["agents", saved.index];
    const edits: EditIntent[] = [];
    if (JSON.stringify(current.models) !== JSON.stringify(saved.models))
      edits.push({ kind: "set", path: [...path, "models"], value: current.models });
    if (current.defaultModel !== saved.defaultModel)
      edits.push(
        current.defaultModel
          ? { kind: "set", path: [...path, "defaultModel"], value: current.defaultModel }
          : { kind: "remove", path: [...path, "defaultModel"] },
      );
    if (!edits.length) return report("No changes to save.");
    const access = studio.editAccess(edits);
    if (!access.allowed) return report(access.reason);
    setBusy(true);
    try {
      studio.edit(edits);
      await studio.validate();
      if (studio.state.phase !== "reviewed" || studio.policyChange())
        return report(studio.state.errors[0]?.message ?? studio.state.message ?? "Review these edits in Settings.");
      const result = await commitAgentEntry(studio, false);
      if (result.kind !== "refused") setDraft(undefined);
      report(
        result.kind === "applied"
          ? result.outcome === "restart-required"
            ? "Models saved. Restart the daemon from Settings."
            : "Models saved."
          : result.message,
      );
    } catch {
      report("Could not finish saving models. Review the draft in Settings.");
    } finally {
      setBusy(false);
    }
  }
  const id = manual.trim();
  return (
    <section
      ref={section}
      tabIndex={-1}
      className="orrery-policy orrery-connect__section"
      aria-label={`Models for ${agentId}`}
    >
      <div className="orrery-connect__head">
        <Text as="h2" style="heading">
          Models for {agentId}
        </Text>
        <span className="orrery-spacer" />
        <Button size="sm" onClick={() => void refresh()} disabled={busy || !window.orrery.agents.ping}>
          Refresh models
        </Button>
        <Button size="sm" onClick={onClose} disabled={busy}>
          Close
        </Button>
      </div>
      <Text style="caption">Refresh starts a session without sending a prompt. Only enabled models are saved.</Text>
      {message && (
        <Text style="caption" as="p">
          {message}
        </Text>
      )}
      {!saved ? (
        <Text style="caption">Waiting for this agent in Settings.</Text>
      ) : (
        <>
          <fieldset ref={choicesFieldset} disabled={busy} className="orrery-connect__section">
            <legend className={textClass("label")}>Enabled models</legend>
            {[...choices.values()].map((m) => (
              <label key={m.id} className="orrery-connect__choice">
                <input
                  type="checkbox"
                  checked={current.models.some((x) => x.id === m.id)}
                  onChange={(e) => {
                    if (!e.target.checked && document.activeElement === e.currentTarget)
                      leftHoldingFocus.current = m.id;
                    toggle(saved.models.find((x) => x.id === m.id) ?? m, e.target.checked);
                  }}
                />
                <Text style="caption">{m.name === m.id ? m.id : `${m.name} (${m.id})`}</Text>
              </label>
            ))}
            <div className="orrery-connect__row">
              <input
                className="orrery-input orrery-text-mono-body"
                ref={manualInput}
                aria-label="Model ID"
                placeholder="Model ID"
                value={manual}
                onChange={(e) => setManual(e.target.value)}
              />
              <Button
                size="sm"
                disabled={!id || current.models.some((m) => m.id === id)}
                onClick={() => {
                  toggle(choices.get(id) ?? { id, name: id }, true);
                  setManual("");
                }}
              >
                Add model
              </Button>
            </div>
            <label className="orrery-connect__row">
              <Text style="label">Default model</Text>
              <select
                className="orrery-input orrery-text-mono-body"
                value={current.defaultModel}
                onChange={(e) => change({ ...current, defaultModel: e.target.value })}
              >
                <option value="">Agent chooses</option>
                {current.models.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.id}
                  </option>
                ))}
              </select>
            </label>
          </fieldset>
          <div className="orrery-connect__row">
            <Button
              size="sm"
              tone="primary"
              disabled={busy || !draft || !!blocked}
              {...(blocked ? { disabledReason: blocked } : {})}
              onClick={() => void save()}
            >
              Save models
            </Button>
            {blocked && !busy && <Text style="caption">{blocked}</Text>}
          </div>
        </>
      )}
    </section>
  );
}
