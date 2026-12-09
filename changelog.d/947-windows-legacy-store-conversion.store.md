The current store format (`operator-journals-v4`) is unchanged: stores already using
`operator-journals-v4` do not need format conversion. On Windows, an older store is now
converted to it once, when this release first opens it, after an owner-only copy is written to
`format-backups/`. There is no supported way yet to restore that copy, to recover a refused store
or to go back to an older release (#1797); see the Windows store entry under Changed before
trying a release that reads only the old format.
