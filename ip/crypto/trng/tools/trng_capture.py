#!/usr/bin/env python3
"""The host's side of ip/crypto/trng/fpga/trng_measure.v: reads the TRNG's
raw samples, its conditioned words and its registers over the Basys 3's
serial port at 2 000 000 baud. No third-party package: termios and os.

    trng_capture.py [--port /dev/ttyUSB1] status
    trng_capture.py [--port ...] div N
    trng_capture.py [--port ...] ctrl WORD
    trng_capture.py [--port ...] raw N FILE      N samples (a multiple of 8),
                                                streamed, packed eight to a
                                                byte with the earliest in
                                                bit 0, written to FILE
    trng_capture.py [--port ...] burst FILE     262 144 consecutive samples
                                                at whatever DIV is
    trng_capture.py [--port ...] cond N FILE    N conditioned 32-bit words,
                                                little-endian, to FILE
    trng_capture.py [--port ...] restart R N SKIP FILE
                                                R restarts (SP 800-90B
                                                3.1.4): each EN low, EN
                                                high, SKIP samples passed
                                                over, N captured; the R rows
                                                of N/8 bytes, one after
                                                another, to FILE

`raw` refuses to keep a capture the board says lost a byte: its samples
would not be consecutive, which every SP 800-90B estimator assumes.
"""

import os
import select
import struct
import sys
import termios
import time

REGS = ["ID", "VERSION", "PARAMS", "CUTOFF", "CTRL", "STATUS", "DIV",
        "DATA", "RAW", "RAW_LOST", "FAILS", "ALT_FAILS", "SAMPLES", "MAXIMA"]


class Port:
    def __init__(self, path):
        self.fd = os.open(path, os.O_RDWR | os.O_NOCTTY)
        attrs = termios.tcgetattr(self.fd)
        attrs[0] = 0                                  # iflag: raw
        attrs[1] = 0                                  # oflag
        attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
        attrs[3] = 0                                  # lflag
        attrs[4] = attrs[5] = termios.B2000000
        attrs[6][termios.VMIN] = 0
        attrs[6][termios.VTIME] = 0
        termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
        termios.tcflush(self.fd, termios.TCIOFLUSH)

    def write(self, data):
        os.write(self.fd, data)

    def read(self, n, timeout=5.0, sink=None):
        """Exactly n bytes, or fewer if nothing arrives for `timeout`
        seconds. With `sink`, bytes go there as they come and are not
        kept."""
        got = bytearray()
        total = 0
        while total < n:
            r, _, _ = select.select([self.fd], [], [], timeout)
            if not r:
                break
            chunk = os.read(self.fd, min(65536, n - total))
            if not chunk:
                break
            total += len(chunk)
            if sink:
                sink.write(chunk)
            else:
                got += chunk
        return bytes(got) if not sink else total

    def drain(self):
        time.sleep(0.05)
        termios.tcflush(self.fd, termios.TCIFLUSH)


def expect(port, tag):
    b = port.read(1)
    if b != tag:
        raise SystemExit(f"expected {tag!r} from the board, got {b!r}")


def status(port):
    port.write(b"S")
    expect(port, b"S")
    data = port.read(56)
    if len(data) != 56:
        raise SystemExit(f"short status: {len(data)} bytes")
    return dict(zip(REGS, struct.unpack("<14I", data)))


def show(regs, out=print):
    for k, v in regs.items():
        out(f"  {k:10s} 0x{v:08x}")
    s = regs["STATUS"]
    out(f"  STATUS: ready {s & 1} error {s >> 1 & 1} startup {s >> 2 & 1} "
        f"rct {s >> 3 & 1} apt {s >> 4 & 1} alt {s >> 5 & 1} running {s >> 7 & 1} "
        f"opst {s >> 8 & 3} standin {s >> 31}")
    f = regs["FAILS"]
    m = regs["MAXIMA"]
    out(f"  failures: rct {f & 0xFFFF} apt {f >> 16} alt {regs['ALT_FAILS'] & 0xFFFF}; "
        f"longest run {m & 0xFFFF}, largest APT count {m >> 16}; "
        f"samples {regs['SAMPLES']}")


def div(port, n):
    port.write(b"D" + struct.pack("<H", n))
    expect(port, b"k")


def ctrl(port, word):
    port.write(b"W" + struct.pack("<I", word))
    expect(port, b"k")


def raw(port, n, path):
    assert n % 8 == 0
    port.write(b"R" + struct.pack("<I", n))
    expect(port, b"R")
    with open(path, "wb") as f:
        got = port.read(n // 8, sink=f)
    tail = port.read(1)
    if got != n // 8 or tail not in (b"\x00", b"\x01"):
        raise SystemExit(f"short capture: {got} of {n // 8} bytes, status {tail!r}")
    if tail == b"\x01":
        os.unlink(path)
        raise SystemExit("the board dropped bytes: the samples are not consecutive "
                         "(raise DIV, or use burst)")
    return got


def burst(port, path):
    port.write(b"B")
    expect(port, b"B")
    with open(path, "wb") as f:
        got = port.read(32768, timeout=30.0, sink=f)
    if got != 32768:
        raise SystemExit(f"short burst: {got} bytes")


def restart(port, rows, n, skip, path):
    assert n % 8 == 0
    with open(path, "wb") as f:
        for r in range(rows):
            port.write(b"X" + struct.pack("<IH", n, skip))
            expect(port, b"X")
            row = port.read(n // 8)
            tail = port.read(1)
            if len(row) != n // 8 or tail != b"\x00":
                raise SystemExit(f"restart {r}: {len(row)} bytes, status {tail!r}")
            f.write(row)


def cond(port, n, path):
    port.write(b"C" + struct.pack("<H", n))
    expect(port, b"C")
    words = 0
    with open(path, "wb") as f:
        while words < n:
            tag = port.read(1, timeout=30.0)
            if tag == b"e":
                raise SystemExit(f"STATUS.ERROR after {words} words")
            if tag != b"w":
                raise SystemExit(f"expected 'w', got {tag!r} after {words} words")
            f.write(port.read(4))
            words += 1
    return words


def main(argv):
    path = "/dev/ttyUSB1"
    if argv[:1] == ["--port"]:
        path, argv = argv[1], argv[2:]
    port = Port(path)
    port.drain()
    cmd = argv[0]
    if cmd == "status":
        show(status(port))
    elif cmd == "div":
        div(port, int(argv[1], 0))
    elif cmd == "ctrl":
        ctrl(port, int(argv[1], 0))
    elif cmd == "raw":
        raw(port, int(argv[1], 0), argv[2])
    elif cmd == "burst":
        burst(port, argv[1])
    elif cmd == "restart":
        restart(port, int(argv[1], 0), int(argv[2], 0), int(argv[3], 0), argv[4])
    elif cmd == "cond":
        cond(port, int(argv[1], 0), argv[2])
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
