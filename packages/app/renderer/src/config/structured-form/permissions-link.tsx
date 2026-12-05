/**
 * An agent's permissions in the settings form (#1365): a link, not fields. Permissions are
 * edited in one place, Agents › Permissions, where the configured rules sit beside the
 * sidecar's and Orrery's own floor in the order Orrery evaluates them. An error the daemon reports
 * under this agent's permissions is still said here, so a refused save is never silent.
 */
import type { JSX } from "react";
import { Button, Text } from "../../ui/index.js";
import { isObject, pathLabel } from "./collection-model.js";
import type { StructuredFormProps } from "./structured-form.js";

const within = (path: readonly unknown[], prefix: readonly unknown[]): boolean =>
  prefix.length <= path.length && prefix.every((part, index) => part === path[index]);

export function PermissionsLink({ form }: { form: StructuredFormProps }): JSX.Element {
  const agents = isObject(form.document) && Array.isArray(form.document.agents) ? form.document.agents : [];
  const entry = agents[form.path[1] as number];
  const agentId = isObject(entry) && typeof entry.id === "string" && entry.id !== "" ? entry.id : undefined;
  const errors = form.errors.filter((error) => within(error.path, form.path));
  const rules = isObject(form.value) && Array.isArray(form.value.rules) ? form.value.rules.length : 0;
  return (
    <div className="orrery-config__section" role="group" aria-label={form.label}>
      <Text style="label-strong">{form.label}</Text>
      <Text style="caption">
        {`${rules === 0 ? "No rules in the config" : rules === 1 ? "1 rule in the config" : `${rules} rules in the config`}. Permissions are edited on Agents, beside the rules "allow always" wrote and in the order Orrery evaluates them.`}
      </Text>
      {errors.map((error) => (
        <Text key={pathLabel(error.path)} style="caption" role="alert">
          {`${pathLabel(error.path)}: ${error.message}`}
        </Text>
      ))}
      {agentId !== undefined && form.onOpenPermissions !== undefined && (
        <Button size="sm" onClick={() => form.onOpenPermissions?.(agentId)}>
          {`Edit permissions for ${agentId}`}
        </Button>
      )}
    </div>
  );
}
