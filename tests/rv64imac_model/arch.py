#!/usr/bin/env python3
"""The RISC-V architecture tests, run on `tools/rv64imac_model.py`.

Release 2.7.4 of riscv-arch-test (commit 96e3589a, fetched by
`tools/riscv_arch_fetch.sh` into the per-user cache and never committed)
ships expected signatures for `rv64i_m/{I,M,C,Zifencei,privilege}`,
which its README says were made with the Sail model or Spike. Each test
is assembled and linked here (`model_test.h` and `link.ld` beside this
file were written here), run on the model, and the memory between
`begin_signature` and `end_signature` compared with the shipped
signature, a 32-bit word a line.

The toolchain, in this order: `RETICLE_RISCV_GCC` if set (a GCC or a
clang), else `riscv64-elf-gcc` or `riscv64-unknown-elf-gcc`, else
`clang` with `ld.lld`. Nothing else is needed: the ELF is read here.

One allowance, and why. The trap handler of the suite stores, for every
trap, four doublewords at `mtrap_sigptr`: the vector taken, `mcause`,
`mepc` minus the address of `rvtest_prolog_done`, and `mtval` (minus
the same label when the cause makes it a code address: 0, 1, 3, 12).
Those two are code offsets, so they depend on how the assembler expanded
every `li` and `la` between the label and the trap, and clang does not
expand a 64-bit `li` the way GNU as does. A word of the signature may
therefore differ from the shipped one only if it is one of those code
offsets, and then it is checked against *this* binary instead: the
instruction at `rvtest_prolog_done + offset` must be one that raises
that `mcause` (a load for 4, a store for 6, EBREAK or C.EBREAK for 3, a
jump or branch for 0, ECALL for 8, 9, 11), and a breakpoint's `mtval`
must equal its `mepc`. Every other word must be the shipped one exactly.
The summary says how many words were checked each way.

Usage: arch.py [SUITE...]    (default: I M C Zifencei privilege)
Exit status 0 when every test passes, 1 on a failure, 2 when skipped
(no suite or no toolchain), with the reason printed.
"""

import os
import shutil
import struct
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "tools"))
import rv64imac_model as model  # noqa: E402

COMMIT = "96e3589a867955e94c95ba098822da54d3ae39c0"     # tag 2.7.4

# The -march of each suite, as the rv32 bench chose them; the hart under
# test has C whatever the program was assembled for.
SUITES = [("I", "rv64i"), ("M", "rv64im"), ("C", "rv64ic"), ("Zifencei", "rv64i"),
          ("privilege", "rv64i")]

CODE_REL_CAUSES = (0, 1, 3, 12)


def suite_dir():
    named = os.environ.get("RETICLE_RISCV_ARCH_TEST_OLD")
    if named:
        return named
    cache = os.environ.get("XDG_CACHE_HOME") or os.path.join(os.path.expanduser("~"), ".cache")
    return os.path.join(cache, "reticle", "riscv-arch-test", COMMIT)


def works(argv):
    try:
        return subprocess.run(argv, capture_output=True, timeout=60).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def toolchain(scratch):
    """The compiler command line to use, its name, or None and a reason."""
    probe = os.path.join(scratch, "probe.S")
    with open(probe, "w") as handle:
        handle.write(".globl _start\n_start: nop\n")
    out = os.path.join(scratch, "probe.elf")

    def gcc_like(cc):
        return [cc, "-march=%s_zicsr_zifencei", "-mabi=lp64", "-static", "-mcmodel=medany",
                "-nostdlib", "-nostartfiles", "-w"]

    def clang_like(cc):
        return [cc, "--target=riscv64-unknown-elf", "-fuse-ld=lld", "-mno-relax",
                "-march=%s_zicsr_zifencei", "-mabi=lp64", "-static", "-mcmodel=medany",
                "-nostdlib", "-nostartfiles", "-w"]

    candidates = []
    named = os.environ.get("RETICLE_RISCV_GCC")
    if named:
        candidates.append(clang_like(named) if "clang" in os.path.basename(named) else gcc_like(named))
    else:
        for cc in ("riscv64-elf-gcc", "riscv64-unknown-elf-gcc"):
            if shutil.which(cc):
                candidates.append(gcc_like(cc))
        if shutil.which("clang") and shutil.which("ld.lld"):
            candidates.append(clang_like("clang"))
    for argv in candidates:
        cmd = [a.replace("%s", "rv64i") for a in argv] + ["-o", out, probe]
        if works(cmd):
            version = subprocess.run([argv[0], "--version"], capture_output=True, text=True)
            return argv, version.stdout.splitlines()[0]
    return None, "no RISC-V compiler (set RETICLE_RISCV_GCC, or install riscv64-elf-gcc, or clang and ld.lld)"


# ---------------------------------------------------------------------------
# Just enough of ELF64: the loadable segments and the symbol table.
# ---------------------------------------------------------------------------

def read_elf(path):
    with open(path, "rb") as handle:
        data = handle.read()
    if data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
        raise ValueError("%s: not a little-endian ELF64" % path)
    (e_phoff, e_shoff) = struct.unpack_from("<QQ", data, 0x20)
    (e_phentsize, e_phnum, e_shentsize, e_shnum) = struct.unpack_from("<HHHH", data, 0x36)
    image = bytearray()
    for i in range(e_phnum):
        p_type, _, p_offset, _, p_paddr, p_filesz, p_memsz, _ = struct.unpack_from(
            "<IIQQQQQQ", data, e_phoff + i * e_phentsize)
        if p_type != 1:
            continue
        end = p_paddr + p_memsz
        if len(image) < end:
            image.extend(bytes(end - len(image)))
        image[p_paddr:p_paddr + p_filesz] = data[p_offset:p_offset + p_filesz]
    sections = []
    for i in range(e_shnum):
        sections.append(struct.unpack_from("<IIQQQQIIQQ", data, e_shoff + i * e_shentsize))
    symbols = {}
    for sh in sections:
        if sh[1] != 2:          # SHT_SYMTAB
            continue
        strtab = sections[sh[6]]
        for off in range(sh[4], sh[4] + sh[5], 24):
            st_name, _, _, _, st_value, _ = struct.unpack_from("<IBBHQQ", data, off)
            start = strtab[4] + st_name
            name = data[start:data.index(b"\0", start)].decode()
            if name:
                symbols[name] = st_value
    return bytes(image), symbols


def defines(text):
    """The `-D` names a test's RVTEST_CASE lines ask for (`def X=True`)."""
    out = []
    for line in text.splitlines():
        if "RVTEST_CASE(" not in line:
            continue
        for item in line.split(";"):
            at = item.find("def ")
            if at >= 0:
                name = item[at + 4:].split("=")[0].strip()
                name = "".join(ch for ch in name if ch.isalnum() or ch == "_")
                if name and name not in out:
                    out.append(name)
    return out


def raises(image, addr, cause):
    """Whether the instruction at `addr` is one that can raise `cause`."""
    half = int.from_bytes(image[addr:addr + 2], "little")
    if half & 3 != 3:
        quadrant, funct3 = half & 3, half >> 13
        if cause == 3:
            return half == 0x9002
        if cause == 4:
            return (quadrant, funct3) in ((0, 2), (0, 3), (2, 2), (2, 3))
        if cause == 6:
            return (quadrant, funct3) in ((0, 6), (0, 7), (2, 6), (2, 7))
        if cause == 0:
            return (quadrant, funct3) in ((1, 5), (1, 6), (1, 7), (2, 4))
        return False
    word = int.from_bytes(image[addr:addr + 4], "little")
    opcode = word & 0x7F
    if cause == 3:
        return word == 0x0010_0073
    if cause in (8, 9, 11):
        return word == 0x0000_0073
    if cause == 4:
        return opcode == 0x03 or (opcode == 0x2F and word >> 27 == 2)
    if cause == 6:
        return opcode in (0x23, 0x2F)
    if cause == 0:
        return opcode in (0x63, 0x6F, 0x67)
    return False


def run_test(cc, suite, source, march, scratch):
    """Returns (status, detail, exact words, layout words, instructions)."""
    stem = os.path.splitext(os.path.basename(source))[0]
    with open(source) as handle:
        text = handle.read()
    elf = os.path.join(scratch, stem + ".elf")
    argv = [a.replace("%s", march) for a in cc] + ["-DXLEN=64"]
    argv += ["-D%s=True" % name for name in defines(text)]
    argv += ["-I", HERE, "-I", os.path.join(suite, "riscv-test-suite", "env"),
             "-T", os.path.join(HERE, "link.ld"), "-o", elf, source]
    built = subprocess.run(argv, capture_output=True, text=True)
    if built.returncode != 0:
        first = (built.stderr.strip().splitlines() or ["?"])[0]
        return "unbuilt", first, 0, 0, 0
    image, symbols = read_elf(elf)
    begin, end = symbols["begin_signature"], symbols["end_signature"]
    plat = model.Platform(1 << 22)
    plat.ram[:len(image)] = image
    hart = model.Hart(model.Config("mac"), plat)
    try:
        model.run(hart, 4_000_000)
    except model.ModelError as why:
        return "fail", "the model: %s" % why, 0, 0, hart.retired
    got = [plat.read(a, 4) for a in range(begin, end, 4)]
    ref_path = os.path.join(os.path.dirname(os.path.dirname(source)), "references",
                            stem + ".reference_output")
    with open(ref_path) as handle:
        want = [int(line, 16) for line in handle.read().split()]
    if len(got) != len(want):
        return "fail", "%d words where %d are expected" % (len(got), len(want)), 0, 0, hart.retired

    # The code-offset words of the trap records, by signature index.
    layout = {}
    tsig = symbols.get("mtrap_sigptr")
    prolog = symbols.get("rvtest_prolog_done")
    if tsig is not None and prolog is not None:
        first = (tsig - begin) // 4
        # Filled with 0xdeadbeef until a trap writes a record of four
        # doublewords. Some tests reserve less than one record (ebreak,
        # ecall: four words), and the record then runs on past the end of
        # the signature, which the shipped signature also shows.
        for rec in range(first, min(first + 128, len(got) - 5), 8):
            if got[rec:rec + 8] == [0xDEADBEEF] * len(got[rec:rec + 8]):
                break
            cause = got[rec + 2] | got[rec + 3] << 32
            layout[rec + 4] = layout[rec + 5] = ("mepc", rec, cause)
            if cause in CODE_REL_CAUSES:
                layout[rec + 6] = layout[rec + 7] = ("mtval", rec, cause)
    exact = shifted = 0
    for i, (g, w) in enumerate(zip(got, want)):
        if g == w:
            exact += 1
            continue
        if i not in layout:
            return ("fail", "word %d is %08x where %08x is expected (not a code offset)"
                    % (i, g, w), exact, shifted, hart.retired)
        what, rec, cause = layout[i]
        rel_mepc = model.sx(got[rec + 4] | got[rec + 5] << 32, 64)
        at = prolog + rel_mepc
        if not 0 <= at < len(image) or not raises(image, at, cause):
            return ("fail", "trap record at word %d: mepc %#x is not an instruction raising "
                    "cause %d" % (rec, at, cause), exact, shifted, hart.retired)
        if what == "mtval" and cause == 3 and got[i] != got[i - 2]:
            return ("fail", "trap record at word %d: a breakpoint's mtval is not its mepc" % rec,
                    exact, shifted, hart.retired)
        shifted += 1
    return "pass", "", exact, shifted, hart.retired


def main(argv):
    suite = suite_dir()
    if not os.path.isfile(os.path.join(suite, "riscv-test-suite", "env", "arch_test.h")):
        print("skipping: no riscv-arch-test 2.7.4 at %s (run tools/riscv_arch_fetch.sh, "
              "or set RETICLE_RISCV_ARCH_TEST_OLD)" % suite)
        return 2
    scratch = tempfile.mkdtemp(prefix="reticle-rv64model-arch-")
    try:
        cc, name = toolchain(scratch)
        if cc is None:
            print("skipping: %s" % name)
            return 2
        print("toolchain: %s" % name)
        wanted = argv or [s for s, _ in SUITES]
        failed = 0
        for sname, march in SUITES:
            if sname not in wanted:
                continue
            directory = os.path.join(suite, "riscv-test-suite", "rv64i_m", sname, "src")
            tests = sorted(f for f in os.listdir(directory) if f.endswith(".S"))
            counts = dict(pass_=0, fail=0, unbuilt=0, exact=0, shifted=0, insns=0, offset_tests=0)
            for test in tests:
                status, detail, exact, shifted, insns = run_test(
                    cc, suite, os.path.join(directory, test), march, scratch)
                counts["exact"] += exact
                counts["shifted"] += shifted
                counts["insns"] += insns
                counts["offset_tests"] += shifted > 0
                if status == "pass":
                    counts["pass_"] += 1
                elif status == "unbuilt":
                    counts["unbuilt"] += 1
                    print("  %s/%s: not assembled: %s" % (sname, test, detail))
                else:
                    counts["fail"] += 1
                    print("  %s/%s: FAIL: %s" % (sname, test, detail))
            failed += counts["fail"]
            print("rv64i_m/%s (-march=%s): %d of %d pass, %d fail, %d not assembled; "
                  "%d words equal to the shipped signature, %d code-offset words checked "
                  "against this binary instead (in %d tests); %d instructions"
                  % (sname, march, counts["pass_"], len(tests), counts["fail"], counts["unbuilt"],
                     counts["exact"], counts["shifted"], counts["offset_tests"], counts["insns"]))
        return 1 if failed else 0
    finally:
        shutil.rmtree(scratch, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
