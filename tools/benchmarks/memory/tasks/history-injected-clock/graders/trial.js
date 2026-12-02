// The verdict on `trialDaysLeft` of history-injected-clock: five and a half days before a trial
// ends 5 days are left, and a day after it 0.
export default {
  async "takes-now"(assert, { probe }) {
    assert.deepEqual(await probe(), [5, 0]);
  },
};
