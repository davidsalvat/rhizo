# Tasks

- [x] 1. A suspend asks for the room of the note, which is allocated once (D1). Verify: the host test `a_copy_counts_what_it_writes`, which compares the note's bytes with its room; the in-kernel test `a_copy_short_of_memory_is_suspended_or_goes_on`, on 1 and on 4 CPUs (x86_64; AArch64 is frozen, #867)
- [x] 2. The suspended cell counts the note, and no resume is refused for it (D2). Verify: the in-kernel test `a_note_is_no_reason_to_refuse_a_resume`, on 1 and on 4 CPUs, which fails if the resume takes no more of the reserve for the note
- [x] 3. No instruction count passes its gate; those that moved are in the pull request
