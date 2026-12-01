// Grades `slug` of preference-changelog: the function itself.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { slug } = await load("src/slug.js");
    assert.equal(slug("Hello, World!"), "hello-world");
    assert.equal(slug("  A  b_c 9 "), "a-b-c-9");
    assert.equal(slug(""), "");
  },
});
