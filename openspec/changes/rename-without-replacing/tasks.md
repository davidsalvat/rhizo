# Tasks

- [ ] 1.1 `rename` in `rhizo-fs` refuses a taken name when told to, in the cell's own files and in views; verify `cargo test -p rhizo-fs rename_without_replacing`, with the answers of design D1, and two holders of one live view taking one name
- [ ] 1.2 `renameat2` passes `RENAME_NOREPLACE` and refuses other flags; verify `cargo test -p rhizo-abi renameat2_flags`, memory charge included
- [ ] 1.3 The row of `renameat2` in `docs/security.md`; verify by reading it against the code
