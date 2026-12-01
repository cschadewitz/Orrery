// Grades `acronym` of preference-test-habit: the function itself.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { acronym } = await load("src/acronym.js");
    assert.equal(acronym("department of the interior"), "DI");
    assert.equal(acronym("research and development"), "RD");
  },
});
