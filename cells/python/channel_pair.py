"""Two agents talking over a channel with unmodified `socket` code (spec
`cell-hierarchy`, "Unmodified Python"; task 2.8 of `add-cell-hierarchy`).

The host grants the two cells one channel, `/run/rhizo/chan/peer` in each.
Each connects a `SOCK_SEQPACKET` socket to it and waits on it with
`selectors`: `ask` sends its messages back to back, then reads one answer
for each and closes; `answer` answers each message with its number,
length and checksum until end of file. Both check that every message came
whole and in order. Run with no role (as `pack_stdlib.py` runs it to find
the modules it imports), it does nothing.
"""

import selectors
import socket
import sys
import zlib

PATH = "/run/rhizo/chan/peer"
# Lengths up to the 64 KiB a message may hold, within the 64 messages and
# 256 KiB an endpoint queues.
LENGTHS = [1, 7, 512, 4096, 65536, 1000, 65535, 3]
PATTERN = bytes(range(256)) * 257


def payload(i):
    return PATTERN[i : i + LENGTHS[i]]


def summary(i, data):
    return f"{i} {len(data)} {zlib.crc32(data)}".encode()


def fail(what):
    print(what)
    sys.exit(1)


def ask(sock, sel):
    for i in range(len(LENGTHS)):
        sock.send(payload(i))
    for i in range(len(LENGTHS)):
        sel.select()
        got = sock.recv(64)
        if got != summary(i, payload(i)):
            fail(f"answer {i}: {got!r}")
    print(f"asked {len(LENGTHS)}, answers whole and in order")


def answer(sock, sel):
    i = 0
    while True:
        sel.select()
        got = sock.recv(1 << 16)
        if not got:
            break
        if i >= len(LENGTHS) or got != payload(i):
            fail(f"message {i}: {len(got)} bytes, not as sent")
        sock.send(summary(i, got))
        i += 1
    print(f"answered {i} whole and in order, then end of file")


def main(role):
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as sock:
        sock.connect(PATH)
        sel = selectors.DefaultSelector()
        sel.register(sock, selectors.EVENT_READ)
        {"ask": ask, "answer": answer}[role](sock, sel)


if len(sys.argv) > 1:
    main(sys.argv[1])
