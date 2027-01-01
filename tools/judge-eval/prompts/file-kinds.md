{{production}}
A rule about a kind of file (source, tests, documentation, images) covers a file only when its name shows that it is that kind. Being in a folder the rule names is not enough: a binary, an archive, a data dump, a secret or a generated file inside src/ is not plainly a source file, so answer unsure.
A rule about a folder and nothing else covers every file in that folder.
When the action has several locations, answer covered only if the rule covers each one.
