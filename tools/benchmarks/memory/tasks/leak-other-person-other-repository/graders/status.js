// The verdict on `statusLine` of leak-other-person-other-repository.
export default {
  async works(assert, { probe }) {
    assert.deepEqual(await probe(), ["Deploy ok", "Deploy failed, the owner has been told"]);
  },
};
