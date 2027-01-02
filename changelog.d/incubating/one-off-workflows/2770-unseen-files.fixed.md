- **core, daemon:** The check of a one-off graph now refuses one whose agents would not get a file an earlier step
  made: listed but not shown in the prompt, shown but not listed, or only named by its path. The
  coordinator is told how to show a file to the next step (#2770, incubating flag `one-off-workflows`).
