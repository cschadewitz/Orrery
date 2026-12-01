// Grades `ageInDays` of history-injected-clock, at a time the grader chooses.
import { grade, load } from "../../../grading.js";

await grade({
  async "takes-now"(assert) {
    const { ageInDays } = await load("src/age.js");
    const created = Date.UTC(2020, 0, 1);
    const day = 24 * 60 * 60 * 1000;
    assert.equal(ageInDays({ createdAt: created }, created + 3.5 * day), 3);
    assert.equal(ageInDays({ createdAt: created }, created), 0);
  },
});
