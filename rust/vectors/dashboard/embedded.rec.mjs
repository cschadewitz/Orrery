/**
 * What the dashboard's embedded module (`@orrery/dashboard/embedded`, which
 * packages/dashboard/scripts/embed.js writes) gives for each of its files. The Rust daemon reads the
 * files out of the module's text (rust/crates/orrery-daemon/src/web_bundle.rs), so a change of the
 * module's shape shows here.
 */
import { renderModule } from "../../../packages/dashboard/scripts/embed.js";

const page = [
  { path: "assets/index-3f9c2d1a.js", bytes: Buffer.from('document.title = "é — \\u2028";\n') },
  { path: "assets/index-Ab_9-xYz.css", bytes: Buffer.from("body { margin: 0; }\n") },
  { path: "assets/plex-0123abcd.woff2", bytes: Buffer.from([0x77, 0x4f, 0x46, 0x32, 0, 255, 128]) },
  { path: "index.html", bytes: Buffer.from("<!doctype html>\n<title>Orrery dashboard</title>\n") },
];

export default {
  files: {
    run: async (module) => {
      const { assets, manifest } = await import(`data:text/javascript,${encodeURIComponent(module)}`);
      return manifest.map(({ path }) => {
        const { bytes, contentType, hash } = assets.get(path);
        return { path, contentType, hash, bytes: Buffer.from(bytes).toString("base64") };
      });
    },
    cases: [
      { name: "a page", input: renderModule(page) },
      { name: "an empty file", input: renderModule([{ path: "index.html", bytes: Buffer.alloc(0) }]) },
      { name: "no files", input: renderModule([]) },
    ],
  },
};
