// @vitest-environment happy-dom
/**
 * `orrery://config/agents/<id>` (#1369): the route, and the landing on that agent's entry in the
 * Config form, at its command, once the form has drawn it.
 */
import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, render } from "@testing-library/react";
import { useState, type JSX } from "react";
import { useAgentEntryLanding } from "../src/config/agent-entry-landing.js";
import { agentSettingsUrl, describeRoute, resolveRoute } from "../src/route-table.js";
import { ConfigField } from "../src/ui/index.js";

/** The two fields of each agent entry the landing reads, as the form draws them. */
function Form({ ids }: { ids: readonly string[] }): JSX.Element {
  return (
    <div data-surface="config">
      {ids.map((id, index) => (
        <details key={id}>
          <summary>{id}</summary>
          <ConfigField label="Agent id" path={`agents[${index}].id`}>
            {(control) => <input {...control} defaultValue={id} />}
          </ConfigField>
          <ConfigField label="Command" path={`agents[${index}].command`}>
            {(control) => <input {...control} defaultValue={`/bin/${id}`} />}
          </ConfigField>
        </details>
      ))}
    </div>
  );
}

let show: (ids: readonly string[]) => void = () => undefined;
function Surface({ request }: { request: { agentId: string } }): JSX.Element {
  const [ids, setIds] = useState<readonly string[]>([]);
  show = setIds;
  useAgentEntryLanding(request);
  return <Form ids={ids} />;
}

afterEach(cleanup);

describe("orrery://config/agents/<id>", () => {
  it("resolves to the agent's entry, round-trips, and nothing else under config/agents does", () => {
    expect(resolveRoute(agentSettingsUrl("codex/ci"))).toEqual({
      kind: "agent-settings",
      surface: "config",
      agentId: "codex/ci",
    });
    expect(resolveRoute("orrery://config/agents")).toBeUndefined();
    expect(resolveRoute("orrery://config/agents/a/b")).toBeUndefined();
    expect(describeRoute({ kind: "agent-settings", surface: "config", agentId: "codex" })).toEqual({
      type: "agent settings",
      id: "codex",
    });
  });

  it("focuses that agent's command once the form draws it, opening the entry", async () => {
    render(<Surface request={{ agentId: "codex" }} />);
    await act(async () => show(["claude", "codex"]));
    const command = document.querySelector<HTMLInputElement>('input[value="/bin/codex"]')!;
    await act(async () => undefined);
    expect(document.activeElement).toBe(command);
    expect(command.closest("details")!.open).toBe(true);
  });

  it("lands nowhere for an agent the form does not have", async () => {
    render(<Surface request={{ agentId: "nobody" }} />);
    await act(async () => show(["claude"]));
    expect(document.activeElement).toBe(document.body);
  });
});
