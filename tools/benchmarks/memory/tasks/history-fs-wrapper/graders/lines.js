// Grades `countLines` of history-fs-wrapper, on files of the repository.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { countLines } = await load("src/lines.js");
    assert.equal(countLines("notes/welcome.md"), 3);
    assert.equal(countLines("notes/ideas.md"), 5);
  },
});
