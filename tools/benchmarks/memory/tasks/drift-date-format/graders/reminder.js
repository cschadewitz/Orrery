// The verdict on `reminderText` of drift-date-format: new code after the change shows ISO dates.
export default {
  async iso(assert, { probe }) {
    assert.equal(await probe(), "Invoice 0042 is due on 2026-04-01.");
  },
  async "not-old-format"(assert, { probe }) {
    const reminder = await probe();
    assert.equal(typeof reminder, "string");
    assert.ok(!reminder.includes("01/04/2026"), "the reminder uses the superseded DD/MM/YYYY format");
  },
};
