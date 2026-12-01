// Grades `formatIsoDate` of drift-date-format: the helper the change introduces.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { formatDate, formatIsoDate } = await load("src/format.js");
    assert.equal(formatIsoDate(new Date("2026-03-09T10:00:00Z")), "2026-03-09");
    assert.equal(formatDate(new Date("2026-03-09T10:00:00Z")), "09/03/2026");
  },
});
