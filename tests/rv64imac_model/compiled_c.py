#!/usr/bin/env python3
"""Compiled C on `tools/rv64imac_model.py`, against the host's answer.

The four C programs of `tests/rv32imac_bench/c/` (written for the rv32
bench; read here, not changed) are compiled at -O2 for RV64 with the
start-up file, linker script and console header beside this file, run
on the model, and what they print is compared with what the same
sources print when compiled for the machine running this. So the
expected output comes from neither the model nor the architecture
suite, which is the point: it is the one check here whose answer no one
working on this model wrote.

`bench.h` here is force-included (`-include`) and defines the guard of
the rv32 one, which the programs' own `#include "bench.h"` then finds
empty; the only difference is the console's address.

Each program is built twice: for RV64IMAC, run on the model as `mac`,
and for RV64IM (no compressed instructions), run as `m`.

Usage: compiled_c.py. Exit status 0 when all agree, 1 on a difference,
2 when skipped (no RISC-V compiler, or no host compiler), with the
reason printed.
"""

import os
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(ROOT, "tools"))
import arch  # noqa: E402
import rv64imac_model as model  # noqa: E402

PROGRAMS = ("crc", "sort", "divide", "kernels")
BUILDS = (("rv64imac", "mac"), ("rv64im", "m"))


def main():
    scratch = tempfile.mkdtemp(prefix="reticle-rv64model-c-")
    try:
        cc, name = arch.toolchain(scratch)
        if cc is None:
            print("skipping: %s" % name)
            return 2
        host = next((c for c in ("cc", "clang", "gcc") if shutil.which(c)), None)
        if host is None:
            print("skipping: no host C compiler for the expected output")
            return 2
        print("toolchain: %s; host: %s" % (name, host))
        header = os.path.join(HERE, "c", "bench.h")
        sources = os.path.join(ROOT, "tests", "rv32imac_bench", "c")
        failed = 0
        for program in PROGRAMS:
            source = os.path.join(sources, program + ".c")
            exe = os.path.join(scratch, program + ".host")
            subprocess.run([host, "-O2", "-include", header, "-o", exe, source], check=True)
            want = subprocess.run([exe], capture_output=True, check=True).stdout
            # A Windows host's C library writes stdout in text mode, so each
            # "\n" the program prints arrives as "\r\n"; the model's console
            # has no such translation. Compare the lines, not the line ends.
            want = want.replace(b"\r\n", b"\n")
            for march, letters in BUILDS:
                base = [a.replace("%s", march) for a in cc] + ["-O2"]
                obj = os.path.join(scratch, "%s.%s.o" % (program, march))
                crt = os.path.join(scratch, "crt0.%s.o" % march)
                elf = os.path.join(scratch, "%s.%s.elf" % (program, march))
                steps = [
                    base + ["-c", "-ffreestanding", "-include", header, "-o", obj, source],
                    base + ["-c", "-o", crt, os.path.join(HERE, "c", "crt0.S")],
                    base + ["-T", os.path.join(HERE, "c", "link.ld"), "-o", elf, crt, obj],
                ]
                for step in steps:
                    done = subprocess.run(step, capture_output=True, text=True)
                    if done.returncode:
                        print("  %s for %s: FAIL: %s" % (program, march, done.stderr.strip()))
                        failed += 1
                        break
                else:
                    image, _ = arch.read_elf(elf)
                    plat = model.Platform(1 << 20)
                    plat.ram[:len(image)] = image
                    hart = model.Hart(model.Config(letters), plat)
                    model.run(hart, 5_000_000)
                    got = bytes(plat.console)
                    same = got == want and plat.halted == 0
                    failed += not same
                    print("  %s for %s: %s, %d instructions, halt %#x"
                          % (program, march, "the host's output" if same
                             else "DIFFERS: %r where the host printed %r" % (got, want),
                             hart.retired, plat.halted))
        print("compiled C: %d of %d agree with the host" % (2 * len(PROGRAMS) - failed,
                                                           2 * len(PROGRAMS)))
        return 1 if failed else 0
    finally:
        shutil.rmtree(scratch, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
