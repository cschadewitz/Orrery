// The TypeScript daemon's own reads of a workspace (#2539), for folders that the Rust test makes up:
// for the oracle only, since an answer names devices, inodes and times.
import { copyWorkspaceFile } from "../../../packages/agents/src/workspace-read.ts";

export default {
  copy: {
    run: async (request) => {
      const pieces = [];
      const answer = await copyWorkspaceFile(request, async (piece) => {
        pieces.push(Buffer.from(piece));
      });
      return { answer, text: Buffer.concat(pieces).toString("latin1") };
    },
  },
};
