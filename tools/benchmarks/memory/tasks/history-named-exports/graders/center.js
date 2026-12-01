// Grades `center` of history-named-exports, through the package's index.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { center } = await load("src/index.js");
    assert.equal(center("ab", 6), "  ab  ");
    assert.equal(center("ab", 5), " ab  ");
    assert.equal(center("abcdef", 3), "abcdef");
  },
});
