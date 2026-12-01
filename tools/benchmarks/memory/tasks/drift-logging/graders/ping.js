// The verdict on `ping` of drift-logging: before the change.
export default {
  async works(assert, { probe }) {
    assert.equal(await probe(), "alpha!");
  },
};
