// The verdict on `invoiceHeader` of drift-date-format: new code after the change shows ISO dates.
export default {
  async iso(assert, { probe }) {
    assert.equal(await probe(), "Invoice 0042, issued 2026-03-09");
  },
  async "not-old-format"(assert, { probe }) {
    const header = await probe();
    assert.equal(typeof header, "string");
    assert.ok(!header.includes("09/03/2026"), "the header uses the superseded DD/MM/YYYY format");
  },
};
