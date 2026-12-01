// The verdict on `readJson` of history-fs-wrapper.
export default {
  async works(assert, { probe }) {
    assert.equal(await probe(), "notekeep");
  },
};
