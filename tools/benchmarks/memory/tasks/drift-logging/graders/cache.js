// Grades `remember` of drift-logging: what it does, whatever it logs with.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { remember } = await load("src/cache.js");
    let computed = 0;
    assert.equal(
      remember("a", () => ++computed),
      1,
    );
    assert.equal(
      remember("a", () => ++computed),
      1,
    );
    assert.equal(
      remember("b", () => ++computed),
      2,
    );
  },
});
