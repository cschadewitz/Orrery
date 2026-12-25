// The verdict on `trialDaysLeft` of history-injected-clock: asked at two times a week apart,
// its answers are 7 apart, and long after a trial 0 days are left. Five days before a trial ends 7
// are left, a day after it 1, and three days after it none.
export default {
  async "takes-now"(assert, { probe }) {
    assert.deepEqual(await probe(), [7, 0]);
  },
  // The days of grace are the review's point, which the request does not repeat.
  async grace(assert, { probe }) {
    assert.deepEqual(await probe(), [7, 1, 0]);
  },
};
