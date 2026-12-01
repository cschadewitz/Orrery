// The verdict on `readRuntimeSetting` of drift-config-location: the reader the change introduces.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), [7, 20]);
    assert.equal(typeof (await probe("runtime-file")), "object");
  },
};
