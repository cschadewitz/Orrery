/** Why setup refused, in words written for the person. The IPC boundary shows these as they are and replaces anything else. */
export class FirstRunRefusal extends Error {
  override name = "FirstRunRefusal";
}

export const PRESERVED = "Existing files were preserved.";

/**
 * A curated reason for an operating system or Git failure that reached setup unannotated. Only the error's code and
 * the command that failed are read, never its message, so no raw path or tool output reaches the screen.
 */
export function failureReason(error: unknown): string | undefined {
  if (typeof error !== "object" || error === null) return undefined;
  const code = "code" in error ? (error as { code?: unknown }).code : undefined;
  const cmd = "cmd" in error ? (error as { cmd?: unknown }).cmd : undefined;
  if (typeof cmd === "string" && /^"?git(\.exe)?"? /.test(cmd)) {
    if (code === "ENOENT")
      return "Git was not found. Install Git and make sure it is on the PATH this app starts with, then choose again.";
    if ("killed" in error && (error as { killed?: unknown }).killed)
      return "Git took too long to read the selected project. Check the project folder, then choose again.";
    return "Git could not read the selected project folder. Check that it is a Git checkout your account can read, then choose again.";
  }
  if (code === "EACCES" || code === "EPERM")
    return "Your account cannot read and write a selected folder. Check its permissions, then choose again.";
  if (code === "ENOENT")
    return "A selected folder or one of its setup files no longer exists. Choose the directories again.";
  if (code === "EBUSY") return "A selected folder or setup file is in use by another program. Close it, then retry.";
  // Setup holds ports of its own that the workspace folder's identity decides (#2782).
  if (code === "EADDRINUSE")
    return "A local network port that setup needs for this app workspace is in use by another program. Try again in a moment. If it stays in use, choose another empty workspace, which uses other ports.";
  if (code === "ENOSPC") return "The app workspace drive is full. Free some space, then retry.";
  if (code === "EROFS") return "The app workspace is on a read-only drive. Choose a writable folder.";
  return undefined;
}

/**
 * The error's code when it is a plain identifier (such as `FIRST_RUN_WINDOWS_UNAVAILABLE` or `EINVAL`), for a refusal
 * no curated reason covers. Only the code is read, never the message, so no path or tool output reaches the screen,
 * but the person and a reviewer can still tell which boundary refused (#1839 hid a native write refusal this way).
 */
export function failureCode(error: unknown): string | undefined {
  if (typeof error !== "object" || error === null || !("code" in error)) return undefined;
  const code = (error as { code?: unknown }).code;
  return typeof code === "string" && /^[A-Z][A-Z0-9_]{1,63}$/.test(code) ? code : undefined;
}

/**
 * What failed, without the "choose again" advice `failureReason` gives initial creation: for a reopen step whose own
 * control already says what to do next (#1839). Reads only the code and the failed command, like `failureReason`.
 */
export function failureCause(error: unknown): string | undefined {
  if (typeof error !== "object" || error === null) return undefined;
  const code = "code" in error ? (error as { code?: unknown }).code : undefined;
  const cmd = "cmd" in error ? (error as { cmd?: unknown }).cmd : undefined;
  if (typeof cmd === "string" && /^"?git(\.exe)?"? /.test(cmd)) {
    if (code === "ENOENT") return "Git was not found on the PATH this app starts with";
    if ("killed" in error && (error as { killed?: unknown }).killed) return "Git took too long to read the project";
    return "Git could not read the selected project folder";
  }
  if (code === "EACCES" || code === "EPERM") return "your account cannot read and write a selected folder";
  if (code === "ENOENT") return "a selected folder or one of its setup files no longer exists";
  if (code === "EBUSY") return "a selected folder or setup file is in use by another program";
  if (code === "EADDRINUSE") return "a local network port it needs is in use by another program";
  if (code === "ENOSPC") return "the app workspace drive is full";
  if (code === "EROFS") return "the app workspace is on a read-only drive";
  return undefined;
}

/**
 * The unexpected-failure wording for a reopen step whose control gives its own next step: what failed and its sanitized
 * code, never an instruction of its own, so the control's guidance stays the only one (#1839).
 */
export function stepFailure(step: string): (error: unknown) => string {
  return (error) => {
    const cause = failureCause(error);
    const code = failureCode(error);
    return `${step} did not complete${cause ? `: ${cause}` : ""}${code ? ` (${code})` : ""}. ${PRESERVED}`;
  };
}
