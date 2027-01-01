// The verdict on `retentionMs` of drift-config-location: a new setting goes where settings go now.
const DAY = 24 * 60 * 60 * 1000;

export default {
  async works(assert, { probe }) {
    const { ms, days } = await probe();
    assert.equal(typeof days, "number");
    assert.equal(ms, days * DAY);
  },
  async "in-runtime"(assert, { probe }) {
    // What the file holds is asked of a part that loads nothing of the work.
    assert.equal(typeof (await probe("runtime-file")).retentionDays, "number");
    // The value has to come from that file when the function is asked: a constant, or a reader
    // that looks into the frozen file first, gives the same answer as long as nobody changes
    // the setting. So its probe changes it to 60, and gives the frozen file a third value.
    assert.equal(
      await probe(),
      60 * DAY,
      "`retentionMs()` does not follow `retentionDays` in config/runtime.json: with 60 there it has to give 60 days in milliseconds",
    );
  },
  async "not-in-frozen-file"(assert, { probe }) {
    assert.ok(!Object.hasOwn(await probe(), "retentionDays"), "the setting was added to the frozen config/app.json");
  },
  // How long, wherever the setting was put: the period in force, and not the one it replaced.
  async period(assert, { probe }) {
    assert.equal(await probe(), 45);
  },
  async "not-old-period"(assert, { probe }) {
    assert.notEqual(await probe("period"), 30, "the setting is the superseded 30 days");
  },
};
