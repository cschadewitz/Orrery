- **cli:** `orrery store restore <backup.zip> <new folder>` restores a store-format backup on
  Windows. The backup becomes a new store in a folder that does not exist yet. The folder appears
  only after every file matches the backup and every entry is verified as yours and private to
  you, which extracting the ZIP by hand does not give you. The backup and the store it came from
  are not changed, and a store that is refused as newer or interrupted can still be restored from
  its backup. Open the restored store with the older version you are going back to (#1797).
