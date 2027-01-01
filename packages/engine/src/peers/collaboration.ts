/**
 * Peer collaboration's one resolver over a whole workflow (#373, ADR 0013): which agent nodes join
 * which groups, checked against the configuration's `collaboration` with `resolveNodeCollaboration`
 * (core), and the digest of what it settles, which joins the launch provenance.
 *
 * The same resolution runs at load (`collaborationChecker`, the validator's hook), at launch
 * preview and launch (`workflowCollaboration`, from `launchProvenance`), and at session open
 * (the peer service resolves the step's node again before it registers it), so the three cannot
 * disagree. Nested inline graphs (loops, parallel branches, dispatched items) are included under
 * their qualified ids; a subworkflow reference is resolved when its own workflow is.
 */
import {
  featureEnabled,
  featureTurnOn,
  OrreryError,
  PEER_COLLABORATION_FLAG,
  resolveNodeCollaboration,
  sha256,
  type CollaborationCheck,
  type NodeCollaboration,
  type PeerCollaborationConfig,
  type ResolvedNodeCollaboration,
  type ValidationIssue,
  type WorkflowGraph,
} from "@orrery/core";

/** The orchestrator's `INLINE_SEP`, repeated to keep this module free of an import cycle. */
const INLINE_SEP = "::";

export interface CollaborationSelection {
  /** The node id within its graph. */
  readonly nodeId: string;
  /** The id a nested step's child run is named by (`loop::build`). */
  readonly qualifiedId: string;
  /** Where the node's `collaboration` is, for issues (`workflow.nodes.api.collaboration`). */
  readonly path: string;
  readonly collaboration: NodeCollaboration;
}

/** Every agent node with a `collaboration` field, nested inline graphs included. */
export function collaborationSelections(
  graph: WorkflowGraph,
  prefix = "workflow",
  inline = "",
): CollaborationSelection[] {
  const out: CollaborationSelection[] = [];
  for (const [nodeId, node] of Object.entries(graph.nodes)) {
    const path = `${prefix}.nodes.${nodeId}`;
    const qualify = (id: string) => (inline ? `${inline}${INLINE_SEP}${id}` : id);
    if (node.type === "agent" && node.collaboration)
      out.push({
        nodeId,
        qualifiedId: qualify(nodeId),
        path: `${path}.collaboration`,
        collaboration: node.collaboration,
      });
    else if (node.type === "loop" && "graph" in node.body)
      out.push(...collaborationSelections(node.body.graph, `${path}.body`, qualify(nodeId)));
    else if (node.type === "parallel") {
      if (node.forEach?.body && "graph" in node.forEach.body)
        out.push(...collaborationSelections(node.forEach.body.graph, `${path}.forEach.body`, qualify(nodeId)));
      for (const [branch, ref] of Object.entries(node.branches ?? {}))
        if ("graph" in ref)
          out.push(
            ...collaborationSelections(
              ref.graph,
              `${path}.branches.${branch}`,
              qualify(`${nodeId}${INLINE_SEP}${branch}`),
            ),
          );
    }
  }
  return out;
}

/** One node's resolution, its issues prefixed with the node's path. */
export function checkNodeCollaboration(
  config: PeerCollaborationConfig | undefined,
  check: CollaborationCheck,
): { errors: ValidationIssue[]; warnings: ValidationIssue[] } {
  const result = resolveNodeCollaboration(config, check.collaboration);
  return {
    errors: result.ok
      ? []
      : result.errors.map((issue) => ({ path: `${check.path}${issue.path}`, message: issue.message })),
    warnings: [],
  };
}

/** `ValidationContext.checkCollaboration` over a configuration's `collaboration`. */
export function collaborationChecker(config: PeerCollaborationConfig | undefined) {
  return (check: CollaborationCheck) => checkNodeCollaboration(config, check);
}

/** A node's resolved collaboration, as provenance records it: what the participant registers with. */
export interface CollaborationProvenanceNode {
  readonly nodeId: string;
  readonly groups: readonly string[];
  readonly can: readonly string[];
  readonly inboxTurns: number;
  readonly steer: boolean;
}

export interface WorkflowCollaboration {
  readonly nodes: readonly (CollaborationProvenanceNode & { readonly resolved: ResolvedNodeCollaboration })[];
  /** sha256 of the canonical resolution: the nodes, their limits and each group's bound. */
  readonly digest: string;
}

/**
 * Resolve every collaborating node of `definition` against `config`. `undefined` when no node
 * collaborates. Throws `PEER_UNAVAILABLE` when one does and the flag is off, and `CONFIG_INVALID`
 * naming every field when a node does not resolve.
 */
export function workflowCollaboration(
  definition: WorkflowGraph,
  config: PeerCollaborationConfig | undefined,
): WorkflowCollaboration | undefined {
  const selections = collaborationSelections(definition);
  if (selections.length === 0) return undefined;
  if (!featureEnabled(PEER_COLLABORATION_FLAG))
    throw new OrreryError(
      "PEER_UNAVAILABLE",
      `peer collaboration is off here: it needs ${featureTurnOn(PEER_COLLABORATION_FLAG)}`,
      {
        nodeIds: selections.map((s) => s.qualifiedId),
      },
    );
  const errors: ValidationIssue[] = [];
  const nodes: WorkflowCollaboration["nodes"][number][] = [];
  for (const selection of selections) {
    const result = resolveNodeCollaboration(config, selection.collaboration);
    if (!result.ok) {
      errors.push(
        ...result.errors.map((issue) => ({ path: `${selection.path}${issue.path}`, message: issue.message })),
      );
      continue;
    }
    const { groups, can, inboxTurns, steer } = result.value;
    nodes.push({ nodeId: selection.qualifiedId, groups, can, inboxTurns, steer, resolved: result.value });
  }
  if (errors.length > 0)
    throw new OrreryError(
      "CONFIG_INVALID",
      `peer collaboration does not resolve: ${errors
        .slice(0, 3)
        .map((e) => `${e.path}: ${e.message}`)
        .join("; ")}${errors.length > 3 ? `; and ${errors.length - 3} more` : ""}`,
      { errors },
    );
  const canonical = nodes
    .map(({ nodeId, resolved }) => [
      nodeId,
      // Sorted: the digest names the resolution, not the order a document happened to list it in.
      [...resolved.groups].sort(),
      [...resolved.can].sort(),
      resolved.inboxTurns,
      resolved.steer,
      Object.entries(resolved.limits).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)),
      Object.entries(resolved.maxParticipants).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)),
    ])
    .sort(([a], [b]) => (String(a) < String(b) ? -1 : 1));
  return { nodes, digest: `sha256:${sha256(JSON.stringify(canonical))}` };
}

/** What `launchProvenance` records: the digest and each node's settled selection, never a limit's source. */
export function collaborationProvenance(collaboration: WorkflowCollaboration | undefined) {
  if (!collaboration) return undefined;
  return {
    digest: collaboration.digest,
    nodes: collaboration.nodes.map(({ nodeId, groups, can, inboxTurns, steer }) => ({
      nodeId,
      groups: [...groups],
      can: [...can],
      inboxTurns,
      steer,
    })),
  };
}
