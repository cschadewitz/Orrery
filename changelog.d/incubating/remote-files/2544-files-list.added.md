- **daemon, protocol:** `files.list` names the files of a run or of one of its steps (#2544, protocol
  2.196, incubating flag `remote-files`): artifacts and what agents returned, for a caller with
  `artifacts.read`, and for one who may read the run's workspace (`files.read`) also the files in it that
  the run's file tools wrote or git calls changed since the run began. It names files and opens none,
  and is not a listing of the folder. git's part needs the commit a run began at, which is recorded
  only with `workspace.isolateRoots`; elsewhere the answer says that files made by commands are
  missing. git is asked without the repository's own configuration, so nothing an agent wrote there
  runs.
