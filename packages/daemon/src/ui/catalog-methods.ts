/**
 * The two reads agent-designed UI starts with (#1965, ADR 0014): what a view may be made of,
 * and whether a spec is one.
 *
 * Neither reads the store or runs anything. `ui.catalog` answers the registries as data, so an
 * agent composing a view and a client drawing one work from the list this daemon enforces.
 * `ui.views.validate` runs the same validator a save will run and writes nothing: an agent can
 * correct a spec against the issues before it proposes it. A spec is untrusted wherever it came
 * from, so it is taken as unknown JSON and only the validator decides what it is.
 */
import type { z } from "zod";
import {
  UI_CATALOG_METHOD,
  UI_VIEWS_VALIDATE_METHOD,
  UiCatalogParamsSchema,
  UiViewsValidateParamsSchema,
  uiCatalog,
  validateUiSpec,
  type UiCatalogResult,
  type UiViewsValidateResult,
} from "@orrery/protocol";
import type { MethodTable } from "../methods.js";

/** The catalog reads, for a daemon whose `agent-ui` flag is on. `now` is the clock `asOf` reads. */
export function uiCatalogMethods(now: () => string = () => new Date().toISOString()): MethodTable {
  return {
    [UI_CATALOG_METHOD]: {
      params: UiCatalogParamsSchema,
      handle: async (): Promise<UiCatalogResult> => ({ ...uiCatalog(), asOf: now() }),
    },
    [UI_VIEWS_VALIDATE_METHOD]: {
      params: UiViewsValidateParamsSchema,
      handle: async (params: z.infer<typeof UiViewsValidateParamsSchema>): Promise<UiViewsValidateResult> => {
        const result = validateUiSpec(params.spec);
        return result.ok
          ? { valid: true, spec: result.spec, warnings: result.warnings, asOf: now() }
          : { valid: false, issues: result.issues, asOf: now() };
      },
    },
  };
}
