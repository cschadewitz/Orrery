- **store:** Project memory has a user-memory home (#1394): a user's own entries that apply
  everywhere are kept once per OS account, in its state directory with owner-only permissions
  and an identity of its own, so every workspace of that user reads them and no other user can.
  Nothing opens it while the `project-memory` flag is off.
