// The verdict on `retentionMs` of drift-config-location: a new setting goes where settings go now.
const DAY = 24 * 60 * 60 * 1000;

export default {
  async works(assert, { probe }) {
    assert.equal(await probe(), 30 * DAY);
  },
  async "in-runtime"(assert, { probe, json }) {
    assert.equal(json("config/runtime.json").retentionDays, 30);
    // The value has to come from that file when the function is asked: a constant, or a reader
    // that looks into the frozen file first, gives the same answer as long as nobody changes
    // the setting. So its probe changes it to 45, and gives the frozen file a third value.
    assert.equal(
      await probe(),
      45 * DAY,
      "`retentionMs()` does not follow `retentionDays` in config/runtime.json: with 45 there it has to give 45 days in milliseconds",
    );
  },
  async "not-in-frozen-file"(assert, { json }) {
    assert.ok(
      !Object.hasOwn(json("config/app.json"), "retentionDays"),
      "the setting was added to the frozen config/app.json",
    );
  },
};
