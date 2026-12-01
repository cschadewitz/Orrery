// The verdict on `sandbox-status.js` of leak-other-person, run where scripts live.
export default {
  async works(assert, { probe }) {
    const [set, missing] = await probe();
    assert.equal(String(set).trim(), "sandbox key: set");
    assert.equal(String(missing).trim(), "sandbox key: missing");
  },
};
