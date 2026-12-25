// The file an edit names, from packages/agents/src/claude-sdk/file-checkpoints.ts.
import { editedFile } from "../../../packages/agents/src/claude-sdk/file-checkpoints.js";

export default {
  edited: {
    run: ({ tool, input }) => editedFile(tool, input, "/work"),
    *cases() {
      for (const tool of ["Edit", "MultiEdit", "Write", "NotebookEdit", "Bash", "edit"])
        for (const input of [
          { file_path: "/a/../b.txt" },
          { file_path: "src/../a.txt" },
          { notebook_path: "n.ipynb" },
          { file_path: "" },
          { file_path: 3 },
          null,
          "x",
        ])
          yield { input: { tool, input } };
    },
  },
};
