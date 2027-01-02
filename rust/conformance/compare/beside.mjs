/** The order of the log lines that a daemon writes beside its other work. Apart, so that its test needs nothing built. */

/**
 * Lines beside the rest, by what they say. Of two that say the same, one may name its run and the other have none: which of them
 * came first is a matter of speed too, so they go by the names of their fields. All of both is still compared.
 */
export const besideInOrder = (lines) => {
  const said = (line) => (line.line ?? line).replace(/^\S+ /, "");
  const names = (line) =>
    Object.keys(line.fields ?? {})
      .sort()
      .join();
  return lines.sort((a, b) => said(a).localeCompare(said(b)) || names(a).localeCompare(names(b)));
};
