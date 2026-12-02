- **core:** Mermaid exports (`orca graph`, `orca-cli validate --mermaid` and the plan graph) write
  node names, edge labels, conditions and decision keys as quoted text, so quotes, `|`, `#`,
  brackets, markup and line breaks in them show as typed instead of breaking the diagram. A
  node id Mermaid reads as syntax, such as `end`, is given a stand-in id, and a title that is
  not plain text is quoted.
