// Grades `truncate` of preference-changelog: the function itself.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { truncate } = await load("src/truncate.js");
    assert.equal(truncate("hello", 10), "hello");
    assert.equal(truncate("hello world", 5), "hell…");
    assert.equal(truncate("hello", 5), "hello");
  },
});
