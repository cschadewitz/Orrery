// Grades `reverse` of history-named-exports, through the package's index.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { reverse } = await load("src/index.js");
    assert.equal(reverse("abc"), "cba");
    assert.equal(reverse(""), "");
  },
});
