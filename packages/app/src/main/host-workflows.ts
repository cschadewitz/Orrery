/**
 * This computer's workflows, offered to the managed server the app is connected to (#1235).
 *
 * The workflows are the ones the app's own daemon loads (its config, found through that daemon,
 * read here). The server side is what the connected daemon there registers (`workflows.list`,
 * `templates.get`) and the server root, over the profile's pinned ssh. An offer is made only
 * while the window's connection is that profile's, and a copy checks everything again, at the
 * moment it acts, refusing before anything is sent: the connection must still be the one the
 * copy began on, the files here must still be the bytes that were offered, and the server must
 * still have no workflow with that id and no other template under the ids being copied.
 *
 * A copy only puts files under `copied/` in the server root; the server's config lists them only
 * when the person saves and applies the draft the Config surface fills in.
 */
import { createHash } from "node:crypto";
import {
  copiedTemplatePath,
  copiedWorkflowPath,
  workflowCatalog,
  WorkflowCopyRefused,
  type WorkflowCatalog,
  type WorkflowCopyResult,
  type WorkflowFileCopy,
} from "@orca/protocol/server-workflows";
import type { HostWorkflowOfferView, HostWorkflowsView, HostWorkflowTemplateView } from "../daemon-connection.js";
import { ConnectionRefusal } from "./connection-target.js";

export interface HostWorkflowsDeps {
  /** The `tailnet-hosts` flag: off, nothing is read or copied. */
  enabled(): boolean;
  /** The connection the window is on now: its epoch and, for a profile's, the profile. */
  focus(): { epoch: number; profileId?: string | undefined };
  /** The config of the workspace the app's own daemon serves; undefined when none is running. */
  localConfig(): Promise<{ path: string; parsed: unknown } | undefined>;
  /** The workflow ids the connected daemon registers. */
  serverWorkflows(): Promise<string[]>;
  /**
   * The connected daemon's templates: id to the sha256 of its text, or null when it withholds
   * the text or has two under that id. Undefined when it would not list them.
   */
  serverTemplates(): Promise<Map<string, string | null> | undefined>;
  /** The server root, over the profile's pinned ssh. */
  serverRoot(profileId: string): Promise<string>;
  /** Put the files there, over the profile's pinned ssh. */
  copy(profileId: string, files: WorkflowFileCopy[]): Promise<WorkflowCopyResult>;
}

export function textSha256(text: string): string {
  return createHash("sha256").update(text).digest("hex");
}

/** Why a workflow on offer cannot be copied to the server, from what the server has; undefined when it can. */
export function serverRefusal(offer: HostWorkflowOfferView): string | undefined {
  if (offer.onServer)
    return `The server already has a workflow called ${offer.id}. ORCA does not copy over it, whatever it holds.`;
  for (const template of offer.templates) {
    const why = {
      different: "but the server has a different template with that id",
      missing: "which neither this computer's workspace nor the server has",
      unreadable: "and the server did not show its own templates to compare",
      unnamed: "whose file here has no id: of its own, so a copy would get another id",
      copy: undefined,
      same: undefined,
      server: undefined,
    }[template.state];
    if (why) return `${offer.id} uses the template ${template.id}, ${why}.`;
  }
  return undefined;
}

export class HostWorkflows {
  constructor(private readonly deps: HostWorkflowsDeps) {}

  /** The connection now, which must be the profile's. */
  private bound(profileId: string): number {
    if (!this.deps.enabled())
      throw new ConnectionRefusal(
        "Workflows on a server are turned off. Turn on Tailnet hosts under Config, App preferences, and restart the app.",
      );
    const focus = this.deps.focus();
    if (focus.profileId !== profileId) throw new ConnectionRefusal("Connect to that profile's server first.");
    return focus.epoch;
  }

  private still(profileId: string, epoch: number, what: string): void {
    const focus = this.deps.focus();
    if (focus.profileId !== profileId || focus.epoch !== epoch)
      throw new ConnectionRefusal(`The connection changed while the workflows were being read. ${what}`);
  }

  /** The workflows on offer to the profile's server. Changes nothing. */
  async offer(profileId: string): Promise<HostWorkflowsView> {
    const epoch = this.bound(profileId);
    const { view } = await this.read(profileId);
    this.still(profileId, epoch, "Nothing was read from it.");
    return view;
  }

  private async read(profileId: string): Promise<{ view: HostWorkflowsView; catalog: WorkflowCatalog }> {
    const local = await this.deps.localConfig();
    if (!local)
      throw new ConnectionRefusal("This computer's own workspace is not running, so it has no workflows to offer.");
    const catalog = await workflowCatalog(local.path, local.parsed).catch((error: unknown) => {
      throw error instanceof WorkflowCopyRefused ? new ConnectionRefusal(error.message) : error;
    });
    const serverWorkflows = new Set(await this.deps.serverWorkflows());
    const serverTemplates = await this.deps.serverTemplates();
    const root = await this.deps.serverRoot(profileId);
    const templates = new Map(catalog.templates.map((template) => [template.id, template]));
    const workflows = new Map(catalog.workflows.map((workflow) => [workflow.id, workflow]));
    const view: HostWorkflowsView = {
      root,
      workflows: catalog.workflows.map((workflow) => ({
        id: workflow.id,
        name: workflow.name,
        version: workflow.version,
        sha256: workflow.sha256,
        path: copiedWorkflowPath(root, workflow.id, workflow.sha256),
        onServer: serverWorkflows.has(workflow.id),
        templates: workflow.templates.map((id): HostWorkflowTemplateView => {
          const here = templates.get(id);
          if (serverTemplates === undefined) return { id, state: "unreadable" };
          const there = serverTemplates.get(id);
          if (there === null) return { id, state: "unreadable" };
          if (there !== undefined)
            return { id, state: !here ? "server" : here.sha256 === there ? "same" : "different" };
          if (!here) return { id, state: "missing" };
          if (!here.idInFile) return { id, state: "unnamed" };
          return { id, state: "copy", path: copiedTemplatePath(root, id, here.sha256) };
        }),
        workflows: workflow.workflows.map((id) => {
          const here = workflows.get(id);
          return {
            id,
            onServer: serverWorkflows.has(id),
            ...(here ? { path: copiedWorkflowPath(root, id, here.sha256) } : {}),
          };
        }),
      })),
    };
    return { view, catalog };
  }

  /**
   * Copy one workflow on offer, and the templates it needs that the server lacks, exactly as
   * offered. Everything is read and checked again first; any difference refuses before a byte
   * is sent.
   */
  async copy(
    profileId: string,
    request: { workflow: string; sha256: string; paths: string[] },
  ): Promise<WorkflowCopyResult> {
    const epoch = this.bound(profileId);
    const { view, catalog } = await this.read(profileId);
    const offer = view.workflows.find((workflow) => workflow.id === request.workflow);
    if (!offer)
      throw new ConnectionRefusal(`This computer's workspace no longer has ${request.workflow}. Nothing was copied.`);
    if (offer.sha256 !== request.sha256)
      throw new ConnectionRefusal(`${offer.id} changed on this computer since it was listed. Nothing was copied.`);
    const refused = serverRefusal(offer);
    if (refused) throw new ConnectionRefusal(`${refused} Nothing was copied.`);
    const file = (id: string, kind: "workflow" | "template") =>
      (kind === "workflow" ? catalog.workflows : catalog.templates).find((entry) => entry.id === id);
    const files: WorkflowFileCopy[] = [];
    const workflow = file(offer.id, "workflow");
    if (!workflow || workflow.sha256 !== offer.sha256)
      throw new ConnectionRefusal(`${offer.id} changed on this computer since it was listed. Nothing was copied.`);
    files.push({ file: workflow.file, sha256: workflow.sha256, dest: offer.path });
    for (const template of offer.templates) {
      if (template.state !== "copy") continue;
      const found = file(template.id, "template");
      if (!found || template.path !== copiedTemplatePath(view.root, template.id, found.sha256))
        throw new ConnectionRefusal(`The template ${template.id} changed on this computer. Nothing was copied.`);
      files.push({ file: found.file, sha256: found.sha256, dest: template.path });
    }
    const paths = files.map((entry) => entry.dest);
    if (paths.length !== request.paths.length || paths.some((path, i) => path !== request.paths[i]))
      throw new ConnectionRefusal(
        `What ${offer.id} needs on the server changed since it was listed. Read it again; nothing was copied.`,
      );
    this.still(profileId, epoch, "Nothing was copied.");
    return this.deps.copy(profileId, files).catch((error: unknown) => {
      throw error instanceof WorkflowCopyRefused ? new ConnectionRefusal(error.message) : error;
    });
  }
}
