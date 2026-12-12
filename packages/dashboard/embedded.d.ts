/**
 * Types of `@orrery/dashboard/embedded` (#2008), the module `scripts/embed.js` generates from the
 * dashboard's Vite build. Written by hand so a package that imports it type-checks without the
 * build; the daemon's `AssetSource` (packages/daemon/src/dashboard/options.ts) has the same shape.
 */
/** One file of the web bundle. */
export interface EmbeddedAsset {
  readonly bytes: Uint8Array;
  readonly contentType: string;
  /** SHA-256 of `bytes`, lower-case hex. */
  readonly hash: string;
}
/** The files by path relative to `/dashboard/` (`index.html`, `assets/index-3f9c2d1a.js`). */
export declare const assets: { get(path: string): EmbeddedAsset | undefined };
/** Every file's path, content type, SHA-256 and size, in path order. */
export declare const manifest: readonly {
  readonly path: string;
  readonly contentType: string;
  readonly hash: string;
  readonly size: number;
}[];
