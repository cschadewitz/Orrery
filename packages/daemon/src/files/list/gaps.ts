/** Why files may be missing from a list (#2544), and the sentence for each. None of them names a file. */
const SENTENCES = {
  "no-start": "No commit was recorded for where the run began, so files that a command made or changed are not listed.",
  "own-folder": "Files that a command made or changed in a folder that a step had to itself are not listed.",
  elsewhere: "Files of a step that another daemon ran are not listed, but for those it delivered.",
  changed: "Git could not compare the folder with the commit the run began at, so changed files may be missing.",
  untracked: "Git could not say which files in the folder are new, so some may be missing.",
  nested: "Files in submodules and in repositories inside the folder are not listed.",
  limit: "There are too many changes in the folder to look through, so some files are not listed.",
  names: "Some files are not listed because of what is in their names.",
  many: "The run names more files than a list holds, so some are not listed.",
  gone: "The folder the run worked in is not there any more, so its files are not listed.",
  unreadable: "A folder the run worked in could not be read, so the files there are not listed.",
  host: "The host the run worked on did not answer, so the files in its folder are not listed.",
  unsupported: "This daemon cannot look into the folder the run worked in, so the files there are not listed.",
} as const;

export type Gap = keyof typeof SENTENCES;

export function incomplete(gaps: ReadonlySet<Gap>): string | undefined {
  const sentences = (Object.keys(SENTENCES) as Gap[]).filter((gap) => gaps.has(gap)).map((gap) => SENTENCES[gap]);
  return sentences.length ? sentences.join(" ") : undefined;
}
