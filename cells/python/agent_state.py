# The comparison's agent in CPython (task 7.2 of `add-vm-comparison`,
# design D18): the protocol of `cells/c/agent_state.c`, and its digests.
# It writes every word of its state (argument: MiB, default 1): a page
# pattern copied over all of it, then the first word of every page set to
# the word `agent_state.c` holds there. It prints `agent-ready <MiB>`, then
# answers every line on its standard input with a digest of the first word
# of every page, after which it writes one byte of the state. Exits 0 at
# end of file.
import sys

PAGE = 4096
MASK = (1 << 64) - 1
GOLDEN = 0x9E3779B97F4A7C15
FNV = 0x100000001B3

mib = int(sys.argv[1]) if len(sys.argv) > 1 else 1
size = mib << 20
state = bytearray(b"\xa5" * PAGE) * (size // PAGE)
words = memoryview(state).cast("Q")
step = PAGE // 8
for w in range(0, size // 8, step):
    words[w] = ((w + 1) * GOLDEN) & MASK
print(f"agent-ready {mib}", flush=True)

answered = 0
for _ in sys.stdin.buffer:
    digest = 0
    for word in words[::step]:
        digest = ((digest ^ word) * FNV) & MASK
    answered += 1
    state[(answered * PAGE + 8) % size] ^= 1
    print(f"agent-answer {answered} {digest:016x}", flush=True)
