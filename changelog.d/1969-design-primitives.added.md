- **design:** The primitives an agent-designed view is drawn with (#1969): `Stat` (a count and
  its noun), `StatusCounts` (runs per status, each with its glyph, word and count), `BarList`,
  `DataTable` with typed cells, `ViewStack`, `ViewGrid`, `ViewSection`, `ViewFrame` and `Note`.
  Each is token-bound, reads the same in greyscale and to a screen reader, and takes no colour,
  tone or markup from its caller. New tokens: `data-bar`, `data-track`, `mark-bar`,
  `data-table-max-height` and `view-col-min`. All are at `#preview` in both themes and both
  densities. Nothing uses them yet; views are off behind the `agent-ui` flag.
