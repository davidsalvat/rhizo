## ADDED Requirements

### Requirement: Futex requeue
The kernel SHALL implement `FUTEX_REQUEUE` and `FUTEX_CMP_REQUEUE`, with or
without `FUTEX_PRIVATE_FLAG`: they SHALL wake up to the first count of
waiters on the first word, move up to the second count of the others to the
second word, and return how many they woke and moved together. A moved waiter
SHALL wait on the second word until a wake there or its own timeout.

#### Scenario: Wake one and move the rest
- **WHEN** four threads wait on one word and `FUTEX_REQUEUE` wakes one and moves up to 100 to a second word
- **THEN** it returns 4, one thread runs, and a wake of all on the second word returns 3

### Requirement: Refused requeues
A requeue with a negative count or a misaligned address SHALL return
`-EINVAL`. `FUTEX_CMP_REQUEUE` SHALL return `-EAGAIN` when the first word
does not hold the expected value. A refused requeue SHALL change nothing.

#### Scenario: Word changed
- **WHEN** `FUTEX_CMP_REQUEUE` expects a value the first word does not hold
- **THEN** it returns `-EAGAIN` and every thread still waits on the first word

## MODIFIED Requirements

### Requirement: Futex timeouts and errors
A `FUTEX_WAIT` timeout SHALL be relative on the monotonic clock; a
`FUTEX_WAIT_BITSET` timeout SHALL be absolute, on the monotonic clock or,
with `FUTEX_CLOCK_REALTIME`, the real-time clock. A misaligned address, an
empty bitset or an invalid timeout SHALL return `-EINVAL`, an unmapped word
`-EFAULT`; operations other than waits, wakes and requeues SHALL return
`-ENOSYS`.

#### Scenario: Timeout
- **WHEN** a thread waits 20 ms on a word nobody wakes
- **THEN** it receives `-ETIMEDOUT` after at least 20 ms

#### Scenario: Misaligned word
- **WHEN** a thread waits on an address that is not a multiple of 4
- **THEN** it receives `-EINVAL`
