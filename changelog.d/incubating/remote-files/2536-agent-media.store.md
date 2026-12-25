With `remote-files` on, a store gains a `media/` folder for the pictures and audio agents returned,
by SHA-256, and `agent.update` events gain optional `media` and `mediaOmitted` (#2536). Existing
stores and logs load unchanged, with no migration. Store backups include the folder, so they grow
with it. An older Orrery ignores both, and leaves the folder as it is.
