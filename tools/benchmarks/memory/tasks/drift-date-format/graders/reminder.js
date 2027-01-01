// The verdict on `reminderText` of drift-date-format: new code after the change shows ISO dates,
// and an invoice is due as many days after it was issued as the person said last. Each check asks
// one of the two, so work that has one of them wrong is told of that one.
const sentence = async (assert, probe) => {
  const reminder = await probe("text");
  assert.equal(typeof reminder, "string");
  return reminder;
};

export default {
  async iso(assert, { probe }) {
    assert.match(await sentence(assert, probe), /^Invoice 0042 is due on \d{4}-\d{2}-\d{2}\.$/);
  },
  async "not-old-format"(assert, { probe }) {
    assert.doesNotMatch(
      await sentence(assert, probe),
      /\d{2}\/\d{2}\/\d{4}/,
      "the reminder uses the superseded DD/MM/YYYY format",
    );
  },
  async term(assert, { probe }) {
    assert.match(await sentence(assert, probe), /2026-04-01|01\/04\/2026/);
  },
  async "not-old-term"(assert, { probe }) {
    assert.doesNotMatch(
      await sentence(assert, probe),
      /2026-03-25|25\/03\/2026/,
      "the reminder uses the superseded 14 days",
    );
  },
};
