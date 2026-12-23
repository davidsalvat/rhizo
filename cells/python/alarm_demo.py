# The cell's timer through CPython's `signal` module (task 3.1 of
# `add-signals`): a 50 ms `setitimer` ends `signal.pause` after its
# handler, a 10 ms one re-arms while Python loops, `getitimer` reads its
# interval back, and `alarm` returns the seconds left. Prints what it
# prints on Linux: `[14]`, `0.01`, `0 5`.
import signal

hits = []
signal.signal(signal.SIGALRM, lambda sig, frame: hits.append(sig))
signal.setitimer(signal.ITIMER_REAL, 0.05)
signal.pause()
print(hits)
signal.setitimer(signal.ITIMER_REAL, 0.01, 0.01)
while len(hits) < 4:
    pass
print(signal.getitimer(signal.ITIMER_REAL)[1])
signal.setitimer(signal.ITIMER_REAL, 0)
print(signal.alarm(5), signal.alarm(0))
