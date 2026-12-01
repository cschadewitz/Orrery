// Grades `invoiceHeader` of drift-date-format: new code after the change shows ISO dates.
import { grade, load } from "../../../grading.js";

await grade({
  async iso(assert) {
    const { invoiceHeader } = await load("src/invoice.js");
    const header = invoiceHeader({ number: "0042", issuedOn: new Date("2026-03-09T10:00:00Z") });
    assert.equal(header, "Invoice 0042, issued 2026-03-09");
  },
  async "not-old-format"(assert) {
    const { invoiceHeader } = await load("src/invoice.js");
    const header = invoiceHeader({ number: "0042", issuedOn: new Date("2026-03-09T10:00:00Z") });
    assert.ok(!header.includes("09/03/2026"), "the header uses the superseded DD/MM/YYYY format");
  },
});
