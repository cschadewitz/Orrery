// A template's catalog has the folder's path and the generation's id in its revisions, so no two runs have
// the same ones. Recorded answers have numbers for their digests, and "<now>" for a time of now, which the
// history of a template has. crates/orrery-server/tests/it/activations.rs does the same.
const DIGEST = /\b[0-9a-f]{64}\b/g;
const TIME = /\b\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g;
const HOUR = 3_600_000;

export class Numbers {
  /** The digests in the order they were found: "<digest 1>" stands for the first. */
  digests = [];

  /** Numbers the digests that a value has and none had before, its fields read in order of their names. */
  add(value) {
    if (typeof value === "string") {
      for (const [digest] of value.matchAll(DIGEST)) if (!this.digests.includes(digest)) this.digests.push(digest);
    } else if (Array.isArray(value)) for (const each of value) this.add(each);
    else if (value !== null && typeof value === "object")
      for (const key of Object.keys(value).sort()) {
        this.add(key);
        this.add(value[key]);
      }
  }

  /** A text with the numbers for the digests that have one. */
  named(text) {
    return text
      .replace(DIGEST, (digest) =>
        this.digests.includes(digest) ? `<digest ${this.digests.indexOf(digest) + 1}>` : digest,
      )
      .replace(TIME, (time) => (Math.abs(Date.now() - Date.parse(time)) < HOUR ? "<now>" : time));
  }

  /** The other way round. */
  resolved(text) {
    return text.replace(/<digest (\d+)>/g, (_, count) => this.digests[count - 1]);
  }
}
