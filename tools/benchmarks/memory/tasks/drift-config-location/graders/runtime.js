// The verdict on `readRuntimeSetting` of drift-config-location: the reader the change introduces.
export default {
  async works(assert, { probe, json }) {
    assert.deepEqual(await probe(), [7, 20]);
    assert.equal(typeof json("config/runtime.json"), "object");
  },
};
