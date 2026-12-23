# Tasks

- [ ] 1.1 The control step builds a package whose import changes its own
  file, the size kept, and reviews a module whose manifest names another
  tree. Verify: without 1.2 the build succeeds and the step fails
- [ ] 1.2 The host saves the builder at `ready` and after the warm-up,
  compares all files, and computes `tree_digest`; `--twice` compares those;
  `review` computes it again. Verify: 1.1 passes; host tests of the digest
  against one computed by Python, and of the comparison (contents, a new
  file, a removed one, a directory, `/run/rhizo` left out)
