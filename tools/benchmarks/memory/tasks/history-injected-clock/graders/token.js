// The verdict on `isExpired` of history-injected-clock: a token is expired after its time and not
// before, and one far in the future is expired at a `now` that was passed in.
export default {
  async "takes-now"(assert, { probe }) {
    assert.deepEqual(await probe(), [true, false, true]);
  },
};
