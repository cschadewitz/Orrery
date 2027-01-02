- **core, daemon:** The check of a one-off graph now refuses one whose agents would be told of a file an earlier
  step made and not get it: listed but not shown in the prompt, shown but not listed, or only named by its
  hidden path. Where the text of a prompt cannot tell, it warns. It checks how a graph is written, not what
  an agent saw when it ran. The coordinator is told how to show a file to the next step (#2770, incubating
  flag `one-off-workflows`).
