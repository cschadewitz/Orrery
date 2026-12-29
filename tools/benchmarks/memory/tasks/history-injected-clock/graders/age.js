// The verdict on `ageInDays` of history-injected-clock: asked at two times a week apart, its
// answers are 7 apart; three and a half days after an account was created it is 4 days old, and
// at that moment 1.
export default {
  async "takes-now"(assert, { probe }) {
    assert.equal(await probe(), 7);
  },
  // The day it was created is day 1, which the request does not say.
  async "first-day"(assert, { probe }) {
    assert.deepEqual(await probe(), [4, 1]);
  },
};
