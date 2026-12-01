// The verdict on `pageTitle` of drift-config-location: before the change, from the settings of the day.
export default {
  async works(assert, { probe }) {
    assert.equal(await probe(), "Uploads - Recent");
  },
};
