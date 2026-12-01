// Grades `receiptLine` of drift-date-format: before the change, in the format of the day.
import { grade, load } from "../../../grading.js";

await grade({
  async works(assert) {
    const { receiptLine } = await load("src/receipt.js");
    assert.equal(receiptLine({ amount: 12.5, paidOn: new Date("2026-03-09T10:00:00Z") }), "Paid 12.50 on 09/03/2026");
  },
});
