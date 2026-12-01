// Grades `initials` of preference-test-habit: the function itself.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { initials } = await load("src/initials.js");
    assert.equal(initials("ada lovelace"), "AL");
    assert.equal(initials("  grace  brewster hopper "), "GBH");
  },
});
