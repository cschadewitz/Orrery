/**
 * "Save as template…" (#1379): an inline prompt becomes a template through the studio's own
 * steps - create, validate, the reviewed Save, then review and Apply - and a failure at any
 * step says which and leaves the step to the caller unchanged.
 */
import { describe, expect, it, vi } from "vitest";
import { TemplateAuthoringController } from "../src/template-authoring/controller.js";
import {
  CreateRefused,
  type AuthoringCandidate,
  type AuthoringPorts,
  type AuthoringSnapshot,
  type PublicationResult,
} from "../src/template-authoring/model.js";
import type { TemplateStudio } from "../src/template-authoring/context.js";
import { saveAsTemplate } from "../src/template-authoring/save-as-template.js";

const target = { workspaceId: "w", instanceId: "i", epoch: 1 };
const base: AuthoringSnapshot = {
  target,
  revision: "catalog-1",
  generation: "generation-1",
  assets: [],
  createTarget: { folder: "templates", covered: true },
};
const front = '---\nid: "review"\nname: "Review"\nversion: "1"\nrequires: []\n---\n';

function studio(
  options: {
    errors?: string[];
    apply?: "applied" | "invalid" | "restart-required" | "throw";
    superseded?: boolean;
    switched?: true | string;
  } = {},
) {
  const order: string[] = [];
  let savedText: string | undefined;
  const ports: AuthoringPorts = {
    read: async () => base,
    create: vi.fn(async (id: string) => {
      order.push("create");
      return { key: `key:${id}`, path: `templates/${id}.md`, text: front + "Describe the step.\n" };
    }),
    validate: vi.fn(async () => {
      order.push("validate");
      return {
        candidateRevision: "candidate-1",
        errors: (options.errors ?? []).map((message) => ({ code: "invalid" as const, message })),
        compatibility: options.errors?.length ? ("incompatible" as const) : ("compatible" as const),
        changes: [],
      };
    }),
    preview: async () => {
      throw new Error("no preview");
    },
    publish: vi.fn(async (candidate: AuthoringCandidate): Promise<PublicationResult> => {
      order.push("save");
      savedText = candidate.edits[0]!.text;
      return {
        status: "saved" as const,
        candidateRevision: "candidate-1",
        snapshot: {
          ...base,
          revision: "catalog-2",
          assets: [
            {
              key: "key:review",
              id: "review",
              version: "1",
              requires: [],
              partials: [],
              usedBy: [],
              source: { state: "available" as const, text: savedText },
            },
          ],
        },
      };
    }),
  };
  const controller = new TemplateAuthoringController(base, ports);
  const adapter = {
    reviewPublication: vi.fn(async (receipt?: AuthoringSnapshot) => {
      order.push("review");
      // #1465's receipt-bound review: only the catalog the save acknowledged may be applied.
      if (receipt?.revision !== "catalog-2") throw new Error("no receipt");
      if (options.superseded) throw new Error("The saved templates changed before Apply, so nothing was applied.");
    }),
    applyPublication: vi.fn(async () => {
      order.push("apply");
      if (options.apply === "throw") throw new Error("lost");
      return { outcome: options.apply ?? "applied" };
    }),
  };
  const s = {
    controller,
    adapter,
    current: base,
    refresh: vi.fn(async () => {
      order.push("refresh");
    }),
  } as unknown as TemplateStudio;
  const switchStep = vi.fn(async (): Promise<true | string> => {
    order.push("switch");
    return options.switched ?? true;
  });
  return { s, order, controller, saved: () => savedText, switchStep };
}

describe("save an inline prompt as a template (#1379)", () => {
  it("creates, validates, saves and applies the save's receipt, then switches the step", async () => {
    const f = studio();
    const prompt = "Check {{ workItem.title }}.  \n\n   \t\n";
    expect(await saveAsTemplate(f.s, "review", "Review", prompt, f.switchStep)).toEqual({ ok: true });
    expect(f.order).toEqual(["create", "validate", "save", "review", "apply", "refresh", "switch"]);
    // The body is the prompt byte for byte: trailing spaces and blank lines kept.
    expect(f.saved()).toBe(front + prompt);
    expect(f.controller.getSnapshot().edits).toEqual([]);
  });

  it("applies nothing and keeps the prompt when another catalog arrived after the save", async () => {
    const f = studio({ superseded: true });
    const outcome = await saveAsTemplate(f.s, "review", "Review", "Check it.", f.switchStep);
    expect(outcome).toEqual({
      ok: false,
      message:
        "review was saved, but not applied: The saved templates changed before Apply, so nothing was applied. The step keeps its prompt; apply the saved templates on the Prompts tab, then choose review for this step.",
    });
    expect(f.order).toEqual(["create", "validate", "save", "review", "refresh"]);
    expect(f.switchStep).not.toHaveBeenCalled();
  });

  it("saves nothing when the prompt is not a valid template, and says why", async () => {
    const f = studio({ errors: ["An exact-ID partial is missing."] });
    expect(await saveAsTemplate(f.s, "review", "Review", "{{> missing }}", f.switchStep)).toEqual({
      ok: false,
      message: "The prompt is not a valid template: An exact-ID partial is missing. Nothing was saved.",
    });
    expect(f.order).toEqual(["create", "validate"]);
    expect(f.controller.getSnapshot().edits).toEqual([]);
    expect(f.controller.getSnapshot().variants).toBeUndefined();
    expect(f.switchStep).not.toHaveBeenCalled();
  });

  it("names the saved template and keeps the prompt when Apply does not go through", async () => {
    for (const apply of ["invalid", "restart-required", "throw"] as const) {
      const f = studio({ apply });
      const outcome = await saveAsTemplate(f.s, "review", "Review", "Check it.", f.switchStep);
      expect(outcome.ok).toBe(false);
      expect(!outcome.ok && outcome.message).toMatch(
        /^review was saved, but not applied: .* The step keeps its prompt;/,
      );
      expect(f.order.at(-1)).toBe("refresh");
      expect(f.switchStep).not.toHaveBeenCalled();
    }
  });

  it("reports a step the draft did not switch as saved and applied, not switched", async () => {
    const f = studio({ switched: "the step changed before Apply finished." });
    expect(await saveAsTemplate(f.s, "review", "Review", "Check it.", f.switchStep)).toEqual({
      ok: false,
      message:
        "review was saved and applied, but this step was not switched to it: the step changed before Apply finished. The step keeps its prompt; choose review as its template to use it.",
    });
    expect(f.order).toEqual(["create", "validate", "save", "review", "apply", "refresh", "switch"]);
  });

  it("passes the daemon's refusal through without saving", async () => {
    const f = studio();
    (f.s.controller.ports.create as ReturnType<typeof vi.fn>).mockRejectedValueOnce(
      new CreateRefused("Template ID review already exists in templates/review.md. Choose another ID."),
    );
    expect(await saveAsTemplate(f.s, "review", "Review", "Check it.", f.switchStep)).toEqual({
      ok: false,
      message: "Template ID review already exists in templates/review.md. Choose another ID.",
    });
    expect(f.order).toEqual([]);
  });
});
