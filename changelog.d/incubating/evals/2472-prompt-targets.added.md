- **core/engine:** an eval suite can test one prompt template by itself, with no workflow written for it.
  The check names each value the template reads that a case leaves out, before any trial starts. A
  template that reads another step's artifact cannot be tested yet.
