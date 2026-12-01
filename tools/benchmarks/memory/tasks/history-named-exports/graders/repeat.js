// Grades `repeat` of history-named-exports, through the package's index.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { repeat, pad } = await load("src/index.js");
    assert.equal(repeat("ab", 3), "ababab");
    assert.equal(pad("a", 3), "a  ");
  },
});
