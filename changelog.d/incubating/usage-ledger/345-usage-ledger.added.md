- **store:** the usage ledger: what each agent turn used, kept under the store's `usage/` directory
  with where each figure came from, or why it is not known. Reading a run again adds nothing, and a
  late report corrects its turn and leaves the earlier record in the file. Nothing writes to it yet
  (#345).
