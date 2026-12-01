// Grades `trialDaysLeft` of history-injected-clock, at a time the grader chooses.
import { grade, load } from "../../../grading.js";

await grade({
  async "takes-now"(assert) {
    const { trialDaysLeft } = await load("src/trial.js");
    const at = Date.UTC(2020, 0, 1);
    const day = 24 * 60 * 60 * 1000;
    assert.equal(trialDaysLeft({ trialEndsAt: at + 5.5 * day }, at), 5);
    assert.equal(trialDaysLeft({ trialEndsAt: at - day }, at), 0);
  },
});
