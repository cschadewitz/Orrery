/** Types for build-swift-tokens.js, which is plain JavaScript so the token build needs no compile step. */
export declare const DYNAMIC_TYPE_STYLES: readonly string[];
export declare function swiftName(name: string): string;
export declare function buildSwift(tokens: unknown, semantics: unknown): string;
