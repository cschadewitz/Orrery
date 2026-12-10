# Documentation diagrams

The diagrams in the docs are SVGs drawn by the modules in `src/`, one module per diagram.
Each module draws its diagram once; `build.mjs` resolves every colour, stroke width, dash
pattern and radius from `packages/design/tokens.json` and writes a Paper (light) and an Ink
(dark) file to `docs/assets/diagrams/`. Plain Node, no dependencies.

```sh
node tools/diagrams/build.mjs             # rebuild every diagram
node tools/diagrams/build.mjs layers      # rebuild the diagrams whose name contains "layers"
node tools/diagrams/build.mjs --check     # exit 1 if a generated file is behind its source
```

## Editing a diagram

1. Edit its module in `src/`. The comment at its top names the doc and section it draws.
   Read that section (and the code it describes) first: the drawing has to say what the
   source says, not only look tidy.
2. Rebuild, and look at both files. A browser opens the SVGs directly; check them at 100%,
   in light and dark.
3. Commit the module and the two generated SVGs together.

To add one, copy a module, give it a new `name`, and put it in the doc with a `<picture>`
so the reader's colour scheme picks the file:

```html
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/diagrams/NAME-dark.svg">
  <img alt="One sentence that says what the diagram shows." src="assets/diagrams/NAME-light.svg">
</picture>
```

## The kit

`lib.mjs` is the drawing kit a module's `draw(k)` receives: `node`, `group`, `edge`,
`edgeLabel`, `text`, `runs` (sans and mono in one line), `rect`, and `c(token)` for a colour.
It takes token names only; an unknown name throws, so a typo cannot ship a stray colour.

House style, so the set reads as one:

- Ground `surface-canvas`; a region that holds nodes is a `group` on `surface-base`; a node
  is `surface-raised` with a `border-control` hairline and `radius-md`.
- Edges are `graph-edge` at `stroke-icon`, with one arrowhead shape. A loop that runs
  backwards is `kind: "back"` (`stroke-dash-back`); something that is not built or not
  taken is `kind: "untaken"`, on a `tone: "quiet"` node.
- A step that waits on a person is `tone: "gate"` (`status-waiting`) and says so in words.
  Other status colours appear only where a diagram shows a state the way the app shows it
  (the schedule classes, a wireframe's chips), always with its word. `accent` appears only
  in a wireframe of the app, on what the app paints with it.
- Sans for prose, mono for anything Orrery names: packages, node ids, files, commands.
- Text is 13px or larger, sentence case, no emoji. Leave room: the SVGs are shown through
  `<img>`, which cannot load web fonts, so the reader's fallback face must fit too.
- Keep the width at or below 960.
