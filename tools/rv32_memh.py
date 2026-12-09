#!/usr/bin/env python3
"""Turns a flat RV32 binary into the hex file `$readmemh` loads.

Usage: rv32_memh.py <in.bin> <out.hex> [--words N] [--comment TEXT]...

One 32-bit word per line, eight hex digits, the word at byte address 0
first, each word little-endian as the core reads it: bytes b0 b1 b2 b3 at
addresses 4k..4k+3 become the word b3b2b1b0. A last partial word is padded
with zero bytes. With --words, the image is padded with zero words to
exactly N, and refused if it is longer; padding means a simulation starts
with every word of the RAM known, not `x`. Each --comment becomes a
`// ` line at the top. Written for tools/rv32_firmware.sh; it needs
nothing outside the standard library.
"""

import sys


def main(argv):
    args = list(argv[1:])
    words_wanted = None
    comments = []
    positional = []
    while args:
        arg = args.pop(0)
        if arg == "--words":
            words_wanted = int(args.pop(0), 0)
        elif arg == "--comment":
            comments.append(args.pop(0))
        else:
            positional.append(arg)
    if len(positional) != 2:
        sys.stderr.write(__doc__)
        return 2
    src, dst = positional

    with open(src, "rb") as f:
        data = f.read()
    data += b"\0" * (-len(data) % 4)
    words = [int.from_bytes(data[i : i + 4], "little") for i in range(0, len(data), 4)]
    if words_wanted is not None:
        if len(words) > words_wanted:
            sys.stderr.write(
                f"rv32_memh: {src} is {len(words)} words and the RAM holds {words_wanted}\n"
            )
            return 1
        words += [0] * (words_wanted - len(words))

    with open(dst, "w", newline="\n") as f:
        for line in comments:
            f.write(f"// {line}\n")
        for word in words:
            f.write(f"{word:08x}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
