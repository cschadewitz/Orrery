// Runs `slug` of preference-changelog.
//
// The request says what is not a letter or a digit is dropped, and does not say whether such a
// character between two letters also parts them: `b_c` is `bc` to one reading and `b-c` to the
// other. No text here has one, so every text has one answer under both.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { slug } = await load("src/slug.js");
    return [slug("Hello, World!"), slug("  A  b c 9 "), slug("")];
  },
});
