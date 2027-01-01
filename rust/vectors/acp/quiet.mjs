/**
 * Does `work` without what the ACP library prints of messages that it cannot read. Only for so long: vectors.mjs
 * says on the same console which files are out of date.
 */
export async function quietly(work) {
  const { error } = console;
  console.error = () => {};
  try {
    return await work();
  } finally {
    console.error = error;
  }
}
