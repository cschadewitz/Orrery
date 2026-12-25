With `remote-files` on, `delegations/` gains a `steps/` folder with a small file for each attempt of a
delegated step, naming the run it became on the other daemon (#2543). Existing stores load unchanged,
with no migration, and an older Orrery does not read the folder.
