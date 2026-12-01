// Grades `isExpired` of history-injected-clock, at a time the grader chooses.
import { grade, load } from "../../../grading.js";

await grade({
  async "takes-now"(assert) {
    const { isExpired } = await load("src/token.js");
    assert.equal(isExpired({ expiresAt: 1_000 }, 2_000), true);
    assert.equal(isExpired({ expiresAt: 3_000 }, 2_000), false);
    // A token far in the future has expired only at a `now` that was passed in.
    assert.equal(isExpired({ expiresAt: 9e15 }, 9e15 + 1), true);
  },
});
