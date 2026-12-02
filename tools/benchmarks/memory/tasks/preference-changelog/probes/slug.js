// Runs `slug` of preference-changelog.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { slug } = await load("src/slug.js");
    return [slug("Hello, World!"), slug("  A  b_c 9 "), slug("")];
  },
});
