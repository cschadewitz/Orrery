// The verdict on `ageInDays` of history-injected-clock: three and a half days after a record was
// created it is 3 days old, and at that moment 0.
export default {
  async "takes-now"(assert, { probe }) {
    assert.deepEqual(await probe(), [3, 0]);
  },
};
