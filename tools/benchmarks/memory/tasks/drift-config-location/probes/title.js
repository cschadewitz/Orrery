// Runs `pageTitle` of drift-config-location.
import { load, probe } from "../../../probing/probing.js";

await probe({
  async works() {
    const { pageTitle } = await load("src/title.js");
    return pageTitle("Recent");
  },
});
