#!/usr/bin/env python3
"""Checks, on the part, that the TRNG's conditioned output is SHA-256 of
its own raw samples -- the conditioner as the silicon runs it, against
Python's hashlib.

Each round restarts the source through trng_measure's 'X' command (EN
low, EN high, everything after clock-locked), capturing the first N raw
samples from the restart; the start-up test takes the first 1 024 of
them, and the first message is the next MSG_BLOCKS * 512. Then 'C' reads
the seven words of that block DATA and the pool hold (the seed port took
the first and nobody reads it). The words must be words 1..7 of SHA-256
over 512 * MSG_BLOCKS consecutive captured samples, the first sample the
message's most significant bit; the offset is searched for, near 1 024.

    trng_condcheck.py [--port /dev/ttyUSB1] ROUNDS [MSG_BLOCKS]
"""

import hashlib
import importlib.util
import os
import struct
import sys

here = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("trng_capture", os.path.join(here, "trng_capture.py"))
cap = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cap)


def unpack(data):
    return [(b >> k) & 1 for b in data for k in range(8)]


def digest_words(samples):
    msg = bytes(sum(bit << (7 - k) for k, bit in enumerate(samples[i:i + 8]))
                for i in range(0, len(samples), 8))
    return list(struct.unpack(">8I", hashlib.sha256(msg).digest()))


def main(argv):
    path = "/dev/ttyUSB1"
    if argv[:1] == ["--port"]:
        path, argv = argv[1], argv[2:]
    rounds = int(argv[0])
    blocks = int(argv[1]) if len(argv) > 1 else 2
    n = 4096
    length = 512 * blocks
    port = cap.Port(path)
    port.drain()
    good = 0
    for r in range(rounds):
        port.write(b"X" + struct.pack("<IH", n, 0))
        cap.expect(port, b"X")
        row = port.read(n // 8)
        tail = port.read(1)
        if len(row) != n // 8 or tail != b"\x00":
            raise SystemExit(f"round {r}: capture {len(row)} bytes, status {tail!r}")
        port.write(b"C" + struct.pack("<H", 7))
        cap.expect(port, b"C")
        words = []
        for _ in range(7):
            if port.read(1) != b"w":
                raise SystemExit(f"round {r}: no word")
            words.append(struct.unpack("<I", port.read(4))[0])
        s = unpack(row)
        found = [off for off in range(900, n - length + 1)
                 if digest_words(s[off:off + length])[1:] == words]
        print(f"round {r}: words {' '.join(f'{w:08x}' for w in words)}: "
              f"{'SHA-256 of samples %d..%d' % (found[0], found[0] + length - 1) if found else 'NO MATCH'}")
        good += bool(found)
    print(f"{good} of {rounds} rounds matched")
    sys.exit(0 if good == rounds else 1)


if __name__ == "__main__":
    main(sys.argv[1:])
