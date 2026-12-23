# Tasks

- [x] 1.1 `private::write` and its four callers. Verify with host tests: one
  write made whole in the middle of another, to names that differ only in the
  extension, and each keeps its own bytes; mode 0600 in place of a file others read; a link replaced and what it
  names untouched; nothing left by a write that fails, and the old file kept.
