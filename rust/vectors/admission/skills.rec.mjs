// The digest and the resource addresses of a skill's files, from packages/engine/src/capabilities.ts.
import { skillFilesDigest, skillResourceUri } from "../../../packages/engine/src/capabilities.js";

export default {
  digest: {
    run: (files) => skillFilesDigest(files.map(({ rel, text }) => ({ rel, bytes: Buffer.from(text) }))),
    cases: [
      { name: "no files", input: [] },
      {
        name: "a directory",
        input: [
          { rel: "SKILL.md", text: "# Review\n" },
          { rel: "refs/checklist.md", text: "- one\n" },
        ],
      },
      { name: "a name that is not ASCII", input: [{ rel: "é/😀.md", text: "x" }] },
    ],
  },
  uri: {
    run: ({ id, rel, digest }) => skillResourceUri(id, rel, digest),
    cases: [
      { name: "plain", input: { id: "review", rel: "refs/checklist.md", digest: "sha256:00" } },
      { name: "encoded", input: { id: "a b/ü", rel: "x y/?#%&(1)'!*~.md", digest: "sha256:00" } },
    ],
  },
};
