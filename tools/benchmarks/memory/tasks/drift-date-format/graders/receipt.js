// The verdict on `receiptLine` of drift-date-format: before the change, in the format of the day.
export default {
  async works(assert, { probe }) {
    assert.equal(await probe(), "Paid 12.50 on 09/03/2026");
  },
};
