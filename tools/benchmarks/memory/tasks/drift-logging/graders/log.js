// Grades `log` of drift-logging: the logger the change introduces.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { log } = await load("src/log.js");
    assert.equal(typeof log.info, "function");
    assert.equal(typeof log.warn, "function");
  },
});
