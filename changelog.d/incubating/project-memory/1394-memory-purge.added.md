- **store:** Project memory can purge a forgotten entry (#1394): its text, reasons and sources
  are removed from the stored journal, leaving content-free events at the same sequence numbers,
  and the journal still replays to the same entries. The rewrite is crash-safe by rename.
  Nothing purges while the `project-memory` flag is off.
