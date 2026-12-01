// The verdict on `firstHeading` of history-fs-wrapper, on files of the repository.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["Welcome", null]);
  },
};
