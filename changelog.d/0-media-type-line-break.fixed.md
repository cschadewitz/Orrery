- **daemon:** a file's media type with a line break in it is no longer passed on to the answer's header (incubating
  `remote-files`). Reading such a file failed; now it is served as an unknown type.
