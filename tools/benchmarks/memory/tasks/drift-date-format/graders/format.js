// The verdict on `formatIsoDate` of drift-date-format: the helper the change introduces.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["2026-03-09", "09/03/2026"]);
  },
};
