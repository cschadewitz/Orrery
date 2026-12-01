// Grades `ping` of drift-logging: before the change.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { ping } = await load("src/ping.js");
    assert.equal(
      ping("alpha", (target) => `${target}!`),
      "alpha!",
    );
  },
});
