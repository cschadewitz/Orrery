/**
 * An artifact whose body is not text (#2535): a picture, a PDF, a recording, an archive.
 *
 * Its bytes are stored as the agent wrote them and are never decoded. So nothing that works on
 * text works on one: it has no front matter and no structured data, a secret in it cannot be
 * taken out, and a prompt is told what it is and where instead of what it says. Whether a body
 * is text is its media type's answer (`isTextMediaType`), here as in the daemon.
 */
import { binaryMediaTypeOfPath, isBinaryMediaType, OrreryError, type Artifact, type ArtifactSpec } from "@orrery/core";
import { HostFileTooLarge } from "@orrery/agents";

const MIB = 1024 * 1024;

/** The largest binary deliverable a step may hand in. */
export const MAX_BINARY_DELIVERABLE_BYTES = 256 * MIB;

/**
 * The media type of the deliverable at `path` when it is not text, else undefined: what the
 * workflow declared, or with nothing declared what the file's extension says it is.
 */
export function binaryDeliverableType(spec: ArtifactSpec, path: string): string | undefined {
  if (spec.mediaType) return isBinaryMediaType(spec.mediaType) ? spec.mediaType : undefined;
  return binaryMediaTypeOfPath(path);
}

/**
 * Why no file could pass this deliverable's rules, when they are about text and it is not.
 * Checked before the file is read: nothing in it would change the answer.
 */
export function textRulesOnBinary(spec: ArtifactSpec, mediaType: string): string | undefined {
  const { requiredFields = [], fieldValues = {}, minBodyLength = 0 } = spec.validate ?? {};
  const fields = [...new Set([...requiredFields, ...Object.keys(fieldValues)])];
  const asked = [
    ...(fields.length ? [`front matter (${fields.join(", ")})`] : []),
    ...(minBodyLength > 0 ? [`a text body of at least ${minBodyLength} characters`] : []),
  ];
  if (!asked.length) return undefined;
  return (
    `this deliverable is ${mediaType}, a binary file, but its workflow asks it for ${asked.join(" and ")}. ` +
    `No file written there can pass: say in your answer that the workflow's validate rules or mediaType for it must change`
  );
}

/** What the agent is told about a deliverable over the limit. */
export function tooLargeReason(error: HostFileTooLarge): string {
  const size = error.size === undefined ? "" : ` (${error.size} bytes)`;
  const limit = error.maxBytes % MIB === 0 ? `${error.maxBytes / MIB} MiB` : `${error.maxBytes} bytes`;
  return `the file is too large${size}: a binary deliverable may be at most ${limit}. Write a smaller one`;
}

/** A binary body that holds a secret value the run read: refused whole, before anything is stored. */
export class BinaryHoldsSecret extends OrreryError {
  constructor(details: Record<string, unknown>) {
    super(
      "ARTIFACT_INVALID",
      "the file holds a secret value this run was given, and a value cannot be taken out of a binary file, " +
        "so it was not stored. Write it again without that value",
      details,
    );
  }
}

/**
 * What a prompt or a condition gets as a binary artifact's `content`: what it is and where it is,
 * never its bytes read as text. The path is where the step that made it wrote it, on that step's
 * host. It says the file is an input because the prompt otherwise tells the agent to leave other
 * attempts' files alone.
 */
export function describeBinaryArtifact(a: Artifact): string {
  const where = a.path ? `, path ${a.path}. It is an input: open the file at that path` : "";
  return `[Binary file, not shown as text: name ${a.name}, type ${a.mediaType}, size ${a.size} bytes${where}]`;
}
