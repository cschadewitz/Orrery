/**
 * Phone gates (#476, protocol 2.172; mobile companion): a `gate` node a workflow marks
 * `phone: continue-or-stop` may be answered from a paired phone, because what each of its two
 * options does is fixed and checked here, from the graph, when the workflow is loaded.
 *
 * Nothing is inferred from option ids, labels or the question. A gate is a phone gate only when
 * its author marked it, and a marked gate is refused at load (`validateWorkflow`) unless its graph
 * proves both effects:
 *
 * - It offers exactly two options and declares no Request revision (`revision`).
 * - It has exactly two outgoing edges, and each selects exactly one of the two options: a `when`
 *   that is exactly `choice == '<option id>'` (single or double quotes), or no `when` at all, which
 *   then takes the option no other edge names. Routing tries conditional edges first and the
 *   unconditional one last, and an answer is always one of the gate's ids, so each option reaches
 *   one known node whatever the edges' order.
 * - **Stop**: one option's edge goes to an `end` node whose `outcome` is `cancelled` or `failure`.
 *   Taking it ends the run there, without success, and nothing else runs.
 * - **Continue**: the other option's edge goes to any node that is not such an `end`: the run goes
 *   on past the gate (an `end` with `outcome: success` finishes it successfully).
 * - Its node id, the step name a phone shows, is at most {@link PHONE_GATE_STEP_NAME_MAX} code
 *   points.
 *
 * The engine needs nothing new for either effect: the answer is recorded as any gate answer is,
 * and the run takes the edge when it is resumed. The daemon checks the same thing again on the
 * definition a run pinned, every time it offers or takes a phone answer (`phoneGateOf`).
 */
import type { NodeDef, WorkflowGraph } from "../model/workflow.js";
import { outgoing } from "./graph.js";

/** The one phone gate shape there is. */
export const PHONE_GATE_SHAPE = "continue-or-stop";
export type PhoneGateShape = typeof PHONE_GATE_SHAPE;
/** Unicode code points in a phone gate's step name (its node id). */
export const PHONE_GATE_STEP_NAME_MAX = 80;

/** A verified phone gate: which option continues the run and which stops it. */
export interface PhoneGate {
  shape: PhoneGateShape;
  /** The gate node's id, as its author wrote it. */
  stepName: string;
  continueOptionId: string;
  stopOptionId: string;
}

export type PhoneGateCheck = { ok: true; gate: PhoneGate } | { ok: false; problems: string[] };

const CHOICE = /^\s*choice\s*==\s*(?:'([^'\\]*)'|"([^"\\]*)")\s*$/;

/** The option an edge's `when` selects, `null` for no `when`, `undefined` for anything else. */
function selected(when: string | undefined): string | null | undefined {
  if (when === undefined) return null;
  const m = CHOICE.exec(when);
  return m ? (m[1] ?? m[2]) : undefined;
}

const stops = (node: NodeDef | undefined): boolean =>
  node?.type === "end" && (node.outcome === "cancelled" || node.outcome === "failure");

/**
 * Whether node `nodeId` of `graph` is a phone gate. `undefined`: it is not marked (or is not a
 * gate), so it is answered on the desktop and nothing here applies. Otherwise the verified gate,
 * or every reason it is refused.
 */
export function phoneGateOf(graph: WorkflowGraph, nodeId: string): PhoneGateCheck | undefined {
  const node = graph.nodes[nodeId];
  if (node?.type !== "gate" || node.phone === undefined) return undefined;
  const problems: string[] = [];
  if (node.phone !== PHONE_GATE_SHAPE) problems.push(`phone must be '${PHONE_GATE_SHAPE}'`);
  if ([...nodeId].length > PHONE_GATE_STEP_NAME_MAX)
    problems.push(`a phone gate's id is the step name a phone shows: at most ${PHONE_GATE_STEP_NAME_MAX} characters`);
  if (node.revision) problems.push("a phone gate cannot declare a Request revision (revision)");
  const ids = node.options.map((o) => o.id);
  if (ids.length !== 2 || ids[0] === ids[1]) {
    problems.push("a phone gate offers exactly two options: one continues the run, the other stops it");
    return { ok: false, problems };
  }
  const outs = outgoing(graph, nodeId);
  const routes = new Map<string, string>();
  let fallback: string | undefined;
  if (outs.length !== 2) problems.push("a phone gate has exactly two outgoing edges, one for each option");
  for (const edge of outs) {
    const option = selected(edge.when);
    if (option === undefined)
      problems.push(
        `a phone gate's edge selects an option with exactly "choice == '<id>'" or no 'when' (to '${edge.to}')`,
      );
    else if (option === null) fallback = edge.to;
    else if (!ids.includes(option)) problems.push(`edge to '${edge.to}' selects '${option}', which is not an option`);
    else if (routes.has(option)) problems.push(`two edges select option '${option}'`);
    else routes.set(option, edge.to);
  }
  if (problems.length) return { ok: false, problems };
  for (const id of ids) if (!routes.has(id) && fallback !== undefined) routes.set(id, fallback);
  if (ids.some((id) => !routes.has(id)))
    return { ok: false, problems: ["each of a phone gate's two options needs its own edge"] };
  const [stop, ...more] = ids.filter((id) => stops(graph.nodes[routes.get(id)!]));
  const proceed = ids.filter((id) => !stops(graph.nodes[routes.get(id)!]));
  if (stop === undefined || more.length || proceed.length !== 1)
    return {
      ok: false,
      problems: [
        "a phone gate needs one option whose edge goes to an end node with outcome 'cancelled' or 'failure' (it stops the run) and one whose edge goes anywhere else (it continues the run)",
      ],
    };
  return {
    ok: true,
    gate: { shape: PHONE_GATE_SHAPE, stepName: nodeId, continueOptionId: proceed[0]!, stopOptionId: stop },
  };
}
