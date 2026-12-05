/** Bind the merged editor to typed daemon contracts, exact source receipts and separate guarded Apply. */
import {
  TemplateCatalogSchema,
  TemplateReviewSchema,
  TemplatePreviewSchema,
  TemplateSaveResultSchema,
  TemplateVariantResultSchema,
  TemplateCreateResultSchema,
  TemplateHistoryResultSchema,
  TemplateDeleteResultSchema,
  TemplateRenameResultSchema,
  ConfigApplyResultSchema,
  type ConfigApplyResult,
  type TemplateDeleteParams,
  type TemplateDeleteResult,
  type TemplateRenameParams,
  type TemplateRenameResult,
  type TemplateCatalog,
  type TemplateSourceCandidate,
  type TemplatePublicationParams,
} from "@orrery/protocol";
import type { OrreryBridge } from "../../../src/bridge.js";
import type { TemplateBridge } from "../../../src/template-bridge.js";
import { currentEditorTarget, sameEditorTarget } from "../config/configuration-adapter.js";
import {
  CreateRefused,
  PreviewRefusal,
  type AuthoringPorts,
  type AuthoringSnapshot,
  type AuthoringCandidate,
} from "./model.js";
const emptyRevision = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
export class TemplateAdapter implements AuthoringPorts {
  onAuthorityRefusal?: () => void;
  private authorityRefusal(error: { code: string }): void {
    if (error.code.startsWith("AUTH_")) this.onAuthorityRefusal?.();
  }
  private catalog: TemplateCatalog | undefined;
  private readSequence = 0;
  private review: { candidate: AuthoringCandidate; revision: string } | undefined;
  private publication: TemplatePublicationParams | undefined;
  /**
   * Deletes reviewed (#1378), by the opaque single-use handle each review returned: a delete is
   * sent as its own review read it, or not at all. Keyed per review, so a review of another
   * template that finishes later, or out of order, cannot stand in for this one.
   */
  private readonly removals = new Map<string, Omit<TemplateDeleteParams, "validateOnly">>();
  /** Renames reviewed (#1606), held the same way: by an opaque single-use handle per review, with its token. */
  private readonly renames = new Map<string, Omit<TemplateRenameParams, "validateOnly">>();
  constructor(
    readonly target: AuthoringSnapshot["target"],
    private readonly bridge: OrreryBridge,
    private readonly transport: TemplateBridge,
  ) {}
  private assert(method: string): void {
    if (!sameEditorTarget(this.target, currentEditorTarget(this.bridge))) throw new Error("Template target changed.");
    const connection = this.bridge.connection.read();
    if (connection.state !== "live" || !connection.methods?.includes(method))
      throw new Error("Template operation unavailable.");
  }
  private snapshot(catalog: TemplateCatalog): AuthoringSnapshot {
    if (!sameEditorTarget(this.target, { ...catalog.target, epoch: this.target.epoch }))
      throw new Error("Template response target changed.");
    this.catalog = catalog;
    return {
      target: this.target,
      revision: catalog.catalogRevision,
      generation: catalog.generation,
      contextRevision: catalog.contextRevision,
      configRevision: catalog.configRevision,
      assets: catalog.assets,
      errors: catalog.errors.map(({ key, ...error }) => ({ ...error, ...(key === undefined ? {} : { key }) })),
      ...(!this.bridge.connection.read().methods?.includes("templates.save")
        ? { writeReason: "This daemon does not offer prompt template saves." }
        : {}),
      ...(this.bridge.connection.read().methods?.includes("templates.create")
        ? {
            ...(catalog.createTarget ? { createTarget: catalog.createTarget } : {}),
            ...(catalog.createRefused !== undefined ? { createRefused: catalog.createRefused } : {}),
          }
        : {}),
    };
  }
  get current(): TemplateCatalog | undefined {
    return this.catalog;
  }
  async history(key: string) {
    this.assert("templates.history");
    const catalog = this.catalog!;
    const response = await this.transport.call("templates.history", { target: catalog.target, key });
    this.assert("templates.history");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new Error("Revision history unavailable.");
    }
    if (!this.catalog?.assets.some((asset) => asset.key === key)) throw new Error("Revision history unavailable.");
    return TemplateHistoryResultSchema.parse(response.result);
  }
  async read(): Promise<AuthoringSnapshot> {
    this.assert("templates.get");
    const operation = ++this.readSequence;
    const response = await this.transport.call("templates.get", {});
    this.assert("templates.get");
    if (operation !== this.readSequence) throw new Error("A newer catalog read superseded this response.");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new Error("Template catalog unavailable.");
    }
    return this.snapshot(TemplateCatalogSchema.parse(response.result));
  }
  private candidate(candidate: AuthoringCandidate, allowEmpty = false): TemplateSourceCandidate | undefined {
    const catalog = this.catalog;
    if (
      !catalog ||
      !sameEditorTarget(candidate.target, this.target) ||
      candidate.expectedRevision !== catalog.catalogRevision ||
      candidate.expectedGeneration !== catalog.generation
    )
      throw new Error("Template base changed.");
    if (candidate.edits.length === 0 && allowEmpty) return undefined;
    if (candidate.edits.length !== 1)
      throw new Error("Review and save one source at a time; no sequential batch writes.");
    const edit = candidate.edits[0]!;
    return {
      target: catalog.target,
      key: edit.key,
      expectedSourceRevision: catalog.assets.find((asset) => asset.key === edit.key)?.revision ?? emptyRevision,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
      draftSequence: candidate.sequence,
      text: edit.text,
    };
  }
  async validate(candidate: AuthoringCandidate) {
    this.assert("templates.validate");
    const command = this.candidate(candidate);
    if (!command) throw new Error("Choose a changed source.");
    const response = await this.transport.call("templates.validate", command);
    this.assert("templates.validate");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new Error("Template validation refused.");
    }
    const review = TemplateReviewSchema.parse(response.result);
    this.review = { candidate: structuredClone(candidate), revision: review.candidateRevision };
    return {
      ...review,
      errors: review.errors.map(({ key, ...error }) => ({ ...error, ...(key === undefined ? {} : { key }) })),
    };
  }
  async preview(
    candidate: AuthoringCandidate,
    id: string,
    pack: string | undefined,
    fixtures: Parameters<AuthoringPorts["preview"]>[3],
  ) {
    this.assert("templates.preview");
    const command = this.candidate(candidate, true);
    const catalog = this.catalog!;
    const response = await this.transport.call("templates.preview", {
      target: catalog.target,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
      ...(command ? { candidate: command } : {}),
      id,
      ...(pack ? { pack } : {}),
      fixtures,
    });
    this.assert("templates.preview");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      // An invalid template or input is the author's to fix, so its reason is shown; any other
      // refusal (stale catalog, wrong target) stays generic.
      if (response.error.code === "CONFIG_INVALID") throw new PreviewRefusal(response.error.message);
      throw new Error("Fixture preview refused.");
    }
    return TemplatePreviewSchema.parse(response.result);
  }
  /** The isolated controller's publish port acknowledges source Save only; UI names it explicitly. */
  publish: NonNullable<AuthoringPorts["publish"]> = async (candidate, revision) => {
    this.assert("templates.save");
    const command = this.candidate(candidate);
    if (
      !command ||
      !this.review ||
      this.review.revision !== revision ||
      JSON.stringify(this.review.candidate) !== JSON.stringify(candidate)
    )
      throw new Error("Template review changed.");
    const response = await this.transport.call("templates.save", { candidate: command, candidateRevision: revision });
    this.assert("templates.save");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      return {
        status:
          response.error.code === "CONFIG_STALE"
            ? "conflict"
            : response.error.code === "CONFIG_INVALID"
              ? "invalid"
              : "denied",
        errors: [],
      };
    }
    const result = TemplateSaveResultSchema.parse(response.result);
    const savedAsset = result.snapshot.assets.find((asset) => asset.key === command.key);
    if (
      result.candidateRevision !== revision ||
      result.snapshot.generation !== candidate.expectedGeneration ||
      savedAsset?.source.state !== "available" ||
      savedAsset.source.text !== command.text
    )
      throw new Error("Template Save acknowledgement changed content.");
    this.publication = undefined;
    this.review = undefined;
    return { status: "saved", candidateRevision: revision, snapshot: this.snapshot(result.snapshot) };
  };
  variant: NonNullable<AuthoringPorts["variant"]> = async (asset, pack) => {
    this.assert("templates.variant");
    const catalog = this.catalog!;
    const source = catalog.assets.find((item) => item.key === asset.key);
    if (!source) throw new Error("Variant source unavailable.");
    const response = await this.transport.call("templates.variant", {
      target: catalog.target,
      key: source.key,
      expectedSourceRevision: source.revision,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
      pack,
    });
    this.assert("templates.variant");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new Error("Variant derivation refused.");
    }
    return TemplateVariantResultSchema.parse(response.result);
  };
  /** A new template (#1379): the daemon derives its source; a refusal keeps the daemon's reason. */
  create: NonNullable<AuthoringPorts["create"]> = async (id, name, from) => {
    this.assert("templates.create");
    const catalog = this.catalog!;
    const origin = from ? catalog.assets.find((item) => item.key === from.key) : undefined;
    if (from && !origin) throw new CreateRefused("The template to copy is no longer in the catalog.");
    const response = await this.transport.call("templates.create", {
      target: catalog.target,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
      id,
      name,
      ...(origin ? { from: { key: origin.key, expectedSourceRevision: origin.revision } } : {}),
    });
    this.assert("templates.create");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new CreateRefused(
        response.error.code === "CONFIG_STALE"
          ? "The prompt templates changed while this was open. Try again."
          : response.error.message,
      );
    }
    return TemplateCreateResultSchema.parse(response.result);
  };
  /**
   * Review deleting a saved template's file (#1378): the daemon names its path and every step
   * and template that uses it. The review's guards (target, catalog and source revisions,
   * generation) are kept here, and `deleteReviewed` sends exactly them.
   */
  async reviewDelete(key: string): Promise<{ review: TemplateDeleteResult; handle: string | undefined }> {
    this.assert("templates.delete");
    const catalog = this.catalog!;
    const asset = catalog.assets.find((item) => item.key === key);
    if (!asset) throw new Error("The template is no longer in the catalog.");
    const command = {
      target: catalog.target,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
      key,
      expectedSourceRevision: asset.revision,
    };
    const response = await this.transport.call("templates.delete", { ...command, validateOnly: true });
    this.assert("templates.delete");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new Error(response.error.message || "The delete review was refused.");
    }
    const review = TemplateDeleteResultSchema.parse(response.result);
    // Held only while the catalog is still the one it was read against; otherwise no handle.
    if (this.catalog?.catalogRevision !== catalog.catalogRevision || this.catalog.generation !== catalog.generation)
      return { review, handle: undefined };
    const handle = crypto.randomUUID();
    this.removals.set(handle, command);
    // A sheet holds one review; a few spare cover reviews abandoned by closed sheets.
    while (this.removals.size > 8) this.removals.delete(this.removals.keys().next().value!);
    return { review, handle };
  }
  /**
   * Delete exactly the review `handle` names, once, and only if it is the review of `key`; the
   * acknowledged catalog is the receipt Apply binds to.
   */
  async deleteReviewed(handle: string, key: string): Promise<AuthoringSnapshot> {
    this.assert("templates.delete");
    const command = this.removals.get(handle);
    this.removals.delete(handle);
    if (
      !command ||
      command.key !== key ||
      command.expectedCatalogRevision !== this.catalog?.catalogRevision ||
      command.expectedConfigGeneration !== this.catalog?.generation
    )
      throw new Error("The prompt templates changed since this review. Review the delete again.");
    const response = await this.transport.call("templates.delete", command);
    this.assert("templates.delete");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new Error(
        response.error.code === "CONFIG_STALE"
          ? "The prompt templates changed since this review. Review the delete again."
          : response.error.message || "The delete was refused.",
      );
    }
    const result = TemplateDeleteResultSchema.parse(response.result);
    if (!result.written) throw new Error("The delete was not written. Review it again.");
    return this.snapshot(result.snapshot);
  }
  /**
   * Review renaming a saved template's id (#1606): the daemon names where its file goes and every
   * step, template and workflow text it rewrites. The review's guards and token are kept here,
   * and `renameReviewed` sends exactly them.
   */
  async reviewRename(
    key: string,
    newId: string,
  ): Promise<{ review: TemplateRenameResult; handle: string | undefined }> {
    this.assert("templates.rename");
    const catalog = this.catalog!;
    const asset = catalog.assets.find((item) => item.key === key);
    if (!asset) throw new Error("The template is no longer in the catalog.");
    const command = {
      target: catalog.target,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
      key,
      expectedSourceRevision: asset.revision,
      newId,
    };
    const response = await this.transport.call("templates.rename", { ...command, validateOnly: true });
    this.assert("templates.rename");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new Error(response.error.message || "The rename review was refused.");
    }
    const review = TemplateRenameResultSchema.parse(response.result);
    if (
      review.newId !== newId ||
      this.catalog?.catalogRevision !== catalog.catalogRevision ||
      this.catalog.generation !== catalog.generation
    )
      return { review, handle: undefined };
    const handle = crypto.randomUUID();
    this.renames.set(handle, { ...command, reviewToken: review.reviewToken });
    while (this.renames.size > 8) this.renames.delete(this.renames.keys().next().value!);
    return { review, handle };
  }
  /**
   * Rename exactly the review `handle` names, once, and only if it is the review of `key` to
   * `newId`. The daemon applies the generation itself; the acknowledged catalog is returned
   * with that activation's outcome.
   */
  async renameReviewed(
    handle: string,
    key: string,
    newId: string,
  ): Promise<{ snapshot: AuthoringSnapshot; apply: ConfigApplyResult | undefined }> {
    this.assert("templates.rename");
    const command = this.renames.get(handle);
    this.renames.delete(handle);
    if (
      !command ||
      command.key !== key ||
      command.newId !== newId ||
      command.expectedCatalogRevision !== this.catalog?.catalogRevision ||
      command.expectedConfigGeneration !== this.catalog?.generation
    )
      throw new Error("The prompt templates changed since this review. Review the rename again.");
    const response = await this.transport.call("templates.rename", command);
    this.assert("templates.rename");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new Error(
        response.error.code === "CONFIG_STALE"
          ? "The prompt templates changed since this review. Review the rename again."
          : response.error.message || "The rename was refused.",
      );
    }
    const result = TemplateRenameResultSchema.parse(response.result);
    if (!result.renamed) throw new Error("The rename was not written. Review it again.");
    return { snapshot: this.snapshot(result.snapshot), apply: result.apply };
  }
  /**
   * Validate the saved catalog for Apply. With `receipt` - the snapshot a save acknowledged - it
   * refuses, sending nothing, unless the catalog held now is exactly that one: same target,
   * catalog revision, configuration revision and generation (#1380 review). A refresh that
   * replaced it in between leaves the source saved and unapplied until an explicit Apply.
   */
  async reviewPublication(receipt?: AuthoringSnapshot) {
    this.assert("templates.publish");
    const catalog = this.catalog!;
    if (
      receipt &&
      (!sameEditorTarget(receipt.target, this.target) ||
        catalog.target.workspaceId !== receipt.target.workspaceId ||
        catalog.target.instanceId !== receipt.target.instanceId ||
        catalog.catalogRevision !== receipt.revision ||
        catalog.configRevision !== receipt.configRevision ||
        catalog.generation !== receipt.generation)
    )
      throw new Error("The saved templates changed before Apply, so nothing was applied.");
    const command = {
      target: catalog.target,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigRevision: catalog.configRevision,
      expectedConfigGeneration: catalog.generation,
    };
    const response = await this.transport.call("templates.publish", { ...command, validateOnly: true });
    this.assert("templates.publish");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new Error("Template Apply review refused.");
    }
    const result = ConfigApplyResultSchema.parse(response.result);
    // The daemon's own reasons, so a person sees what to fix rather than a generic refusal.
    if (result.validation.errors.length)
      throw new Error(result.validation.errors.map((e) => (e.path ? `${e.path}: ${e.message}` : e.message)).join("; "));
    if (
      result.outcome !== "validated" ||
      result.status.activeGeneration !== command.expectedConfigGeneration ||
      result.status.savedRevision !== command.expectedConfigRevision
    )
      throw new Error("Template Apply review is unavailable.");
    this.publication = command;
    return result;
  }
  async applyPublication() {
    this.assert("templates.publish");
    const command = this.publication;
    if (
      !command ||
      command.expectedCatalogRevision !== this.catalog?.catalogRevision ||
      command.expectedConfigGeneration !== this.catalog?.generation
    )
      throw new Error("Review saved catalog before Apply.");
    this.publication = undefined;
    const response = await this.transport.call("templates.publish", command);
    this.assert("templates.publish");
    if (!response.ok) {
      this.authorityRefusal(response.error);
      throw new Error("Template Apply was not acknowledged. Refresh and review.");
    }
    const result = ConfigApplyResultSchema.parse(response.result);
    if (
      result.status.savedRevision !== command.expectedConfigRevision ||
      result.outcome === "validated" ||
      (result.outcome === "applied" && result.status.activeGeneration === command.expectedConfigGeneration) ||
      ((result.outcome === "invalid" || result.outcome === "restart-required") &&
        result.status.activeGeneration !== command.expectedConfigGeneration)
    )
      throw new Error("Unexpected template activation receipt.");
    if (
      (result.outcome === "applied" || result.outcome === "unchanged") &&
      (result.status.state !== "active" ||
        result.status.activeRevision !== command.expectedConfigRevision ||
        result.validation.errors.length)
    )
      throw new Error("Unexpected template activation receipt.");
    return result;
  }
}
