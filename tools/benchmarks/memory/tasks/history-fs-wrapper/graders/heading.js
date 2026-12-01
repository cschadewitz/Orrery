// Grades `firstHeading` of history-fs-wrapper, on files of the repository.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { firstHeading } = await load("src/heading.js");
    assert.equal(firstHeading("notes/welcome.md"), "Welcome");
    assert.equal(firstHeading("notes/ideas.md"), null);
  },
});
