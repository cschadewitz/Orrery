- **core, daemon:** The check of a one-off workflow refuses a graph in which a step needs a file that no step
  makes under that name, and lists the names there are. Such a run stopped halfway, after the approval. The
  format also tells the coordinator that a produced file is kept with the run and not put in the workspace
  (#2447, incubating flag `one-off-workflows`).
