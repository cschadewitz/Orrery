/** How a validation finding is marked in the editor (#182): a glyph and a word, never colour alone. */
export const SEVERITY_GLYPH = { error: "✕", warning: "◆", note: "·" } as const;
export const SEVERITY_WORD = { error: "Error", warning: "Warning", note: "Note" } as const;
