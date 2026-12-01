// Runs `firstHeading` of history-fs-wrapper on two files of the repository.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { firstHeading } = await load("src/heading.js");
    return [firstHeading("notes/welcome.md"), firstHeading("notes/ideas.md")];
  },
});
