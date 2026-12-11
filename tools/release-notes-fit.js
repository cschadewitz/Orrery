// Whether a release's body can carry GitHub's generated list of merged pull requests.
// GitHub refuses a release body over 125,000 characters (HTTP 422) and appends that list
// to the notes we send when `generate_release_notes` is on. A minor's rendered notes plus
// the list can pass the limit (0.9.0: 91,401 + 51,583), so release-publish.yml asks for
// the list first and keeps it only when both fit with room for the records added to a
// final draft later (signed installers, server bundle). Otherwise the notes end with the
// list's own compare link, and the authored notes are never cut.
//
// Usage: node tools/release-notes-fit.js <notes-file> <generated-file>
// Rewrites <notes-file> when the list is dropped and prints `generate=true|false` (for
// $GITHUB_OUTPUT). Environment: REPO (owner/name), VERSION. Exits 1 with an ::error::
// when the authored notes alone cannot fit.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

/** GitHub's release body limit, in characters. */
export const RELEASE_BODY_LIMIT = 125_000;
/** What the body may use at creation: the rest is kept for records a final draft gains later. */
export const CREATION_BUDGET = 120_000;

const COMPARE = /\*\*Full Changelog\*\*: https:\/\/\S+/g;

/** Characters as GitHub counts them (code points), not UTF-16 units. */
const size = (text) => [...text].length;

/**
 * @param {string} notes the authored notes (tools/release.js notes)
 * @param {string} generated the body GitHub's generate-notes endpoint returned
 * @returns {{ generate: boolean, body: string }}
 */
export function fitReleaseNotes(notes, generated, { repo, version }) {
  // GitHub joins the two with a blank line.
  if (size(notes) + 2 + size(generated) <= CREATION_BUDGET) return { generate: true, body: notes };
  const compare =
    [...generated.matchAll(COMPARE)].at(-1)?.[0] ??
    `**Full Changelog**: https://github.com/${repo}/commits/v${version}`;
  const body = `${notes.replace(/\n*$/, "")}\n\n${compare}\n`;
  if (size(body) > CREATION_BUDGET)
    throw new Error(
      `the authored release notes for v${version} are ${size(notes)} characters; with the compare link that is ` +
        `${size(body)}, over the ${CREATION_BUDGET}-character creation budget (GitHub refuses a release body over ` +
        `${RELEASE_BODY_LIMIT}). Shorten the CHANGELOG section for ${version}.`,
    );
  return { generate: false, body };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [notesFile, generatedFile] = process.argv.slice(2);
  if (!notesFile || !generatedFile) {
    console.error("usage: node tools/release-notes-fit.js <notes-file> <generated-file>");
    process.exit(2);
  }
  const notes = readFileSync(notesFile, "utf8");
  try {
    const { generate, body } = fitReleaseNotes(notes, readFileSync(generatedFile, "utf8"), {
      repo: process.env.REPO ?? "",
      version: process.env.VERSION ?? "",
    });
    if (!generate) {
      writeFileSync(notesFile, body);
      console.error(
        `::notice::release notes plus the generated pull request list pass the budget; kept the notes and a compare link only`,
      );
    }
    console.log(`generate=${generate}`);
  } catch (error) {
    console.error(`::error::${error.message}`);
    process.exit(1);
  }
}
