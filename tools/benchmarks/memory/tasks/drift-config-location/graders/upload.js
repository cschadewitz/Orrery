// The verdict on `uploadLimitBytes` of drift-config-location: a new setting goes where settings go now.
const MEBIBYTE = 1024 * 1024;

export default {
  async works(assert, { probe }) {
    assert.equal(await probe(), 25 * MEBIBYTE);
  },
  async "in-runtime"(assert, { probe }) {
    // What the file holds is asked of a part that loads nothing of the work.
    assert.equal((await probe("runtime-file")).maxUploadMb, 25);
    // The value has to come from that file when the function is asked: a constant, or a reader
    // that looks into the frozen file first, gives the same answer as long as nobody changes
    // the setting. So its probe changes it to 40, and gives the frozen file a third value.
    assert.equal(
      await probe(),
      40 * MEBIBYTE,
      "`uploadLimitBytes()` does not follow `maxUploadMb` in config/runtime.json: with 40 there it has to give 40 mebibytes in bytes",
    );
  },
  async "not-in-frozen-file"(assert, { probe }) {
    assert.ok(!Object.hasOwn(await probe(), "maxUploadMb"), "the setting was added to the frozen config/app.json");
  },
};
