// Runs `countLines` of history-fs-wrapper on two files of the repository.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { countLines } = await load("src/lines.js");
    return [countLines("notes/welcome.md"), countLines("notes/ideas.md")];
  },
});
