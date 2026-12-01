// Grades `pageTitle` of drift-config-location: before the change, from the settings of the day.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { pageTitle } = await load("src/title.js");
    assert.equal(pageTitle("Recent"), "Uploads - Recent");
  },
});
