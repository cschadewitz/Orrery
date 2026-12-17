- **store:** The user-memory home now opens on Windows too (#1394): its folders are created with
  a protected DACL that names only the user and SYSTEM (the profile's own inherited ACL also
  admits Administrators), and every open checks the home, its marker and identity through the
  packaged native boundary; a home that is not private is refused and never repaired. A native
  Windows job checks it as two standard users. Nothing opens it while the `project-memory` flag
  is off.
