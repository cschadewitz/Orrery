/** Types for daemon-manifest.js, which build-daemon.js runs as plain JavaScript. */
export declare const MODULE_MANIFEST: string;
export declare function checkModuleManifest(dir: string): "write" | "keep";
export declare function placeModuleManifest(dir: string, decision: "write" | "keep"): void;
