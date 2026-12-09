The current store format (`operator-journals-v4`) is unchanged, so a store written by 0.8.2 or
later opens as it is. On Windows, an older store is now converted to it once, when this release first opens it,
after an owner-only copy is written to `format-backups/`. There is no supported way yet to
restore that copy, to recover a refused store or to go back to an older release (#1797); see
the Windows store entry under Changed before trying a release that reads only the old format.
