"""Checks the rings of trng_noise in a routed netlist from `reticle fpga
--routed-netlist`: every stage is its own LUT6, reading the previous stage
(stage 0: the last stage and EN), with the truth table of an inverter (a
NAND for stage 0), so that each ring is a closed loop of STAGES tables."""
import re
import sys

text = open(sys.argv[1]).read()
prefix = sys.argv[2] if len(sys.argv) > 2 else "u_trng.u_noise"
# stage net alias: s[k] = s$not_n
alias = {}
for m in re.finditer(r"assign \\(\S+\.u_ring\.s) \[(\d+)\] = \\(\S+) ;", text):
    alias[m.group(3)] = (m.group(1), int(m.group(2)))
# LUT6 instances
luts = []
for m in re.finditer(r"LUT6 #\(\.INIT\(64'h([0-9A-Fa-f]+)\)\) (\S+)\s+\((.*?)\);", text, re.S):
    init, name, body = m.group(1), m.group(2), m.group(3)
    out = re.search(r"\.O\(\\?(\S+?) ?\)", body)
    ins = re.findall(r"\.(I\d)\((.*?)\),?\n", body)
    luts.append((name, int(init, 16), out.group(1) if out else None, ins))
rings = {}
for name, init, out, ins in luts:
    if out in alias:
        ring, k = alias[out]
        rings.setdefault(ring, {})[k] = (name, init, ins)
ok = True
for ring in sorted(rings, key=lambda r: int(re.search(r"ring\[(\d+)\]", r).group(1))):
    stages = rings[ring]
    n = max(stages) + 1
    problems = []
    if sorted(stages) != list(range(n)):
        problems.append(f"stages {sorted(stages)}")
    for k, (name, init, ins) in stages.items():
        reads = " ".join(v for _, v in ins)
        want = f"{ring} [{(k - 1) % n}]"
        if want not in reads:
            problems.append(f"stage {k} ({name}) does not read {want}: {reads}")
        if k == 0 and "en" not in reads:
            problems.append(f"stage 0 does not read en")
        # The function: with EN high (and the constants as tied), the
        # output is the inverse of the previous stage; stage 0 with EN low
        # is a constant one (the ring stopped).
        def value(pin_vals):
            idx = sum(v << int(p[1]) for p, v in pin_vals.items())
            return (init >> idx) & 1
        for en in ([1, 0] if k == 0 else [1]):
            for prev in [0, 1]:
                vals = {}
                for pin, v in ins:
                    sel = re.search(r"reticle_bits_2_(\d)_\d\(\{(.*)\}\)", v)
                    if sel:
                        # A bit of a two-bit concatenation {hi, lo}:
                        # bit 0 is the second named net.
                        parts = [x.strip() for x in sel.group(2).split(",")]
                        net = parts[1] if sel.group(1) == "0" else parts[0]
                        vals[pin] = prev if want.split(" ")[0] in net else en
                    elif want in v:
                        vals[pin] = prev
                    elif "en" in v:
                        vals[pin] = en
                    elif "1'b1" in v:
                        vals[pin] = 1
                    else:
                        vals[pin] = 0
                expect = (1 - prev) if en else 1
                if value(vals) != expect:
                    problems.append(f"stage {k} ({name}) is not an inverter (en={en}, in={prev})")
    print(f"{ring}: {n} stages, {len(stages)} LUT6, closed loop: {'yes' if not problems else 'NO'}")
    for p in problems:
        ok = False
        print("   ", p)
print("all rings closed" if ok and rings else "PROBLEMS")
sys.exit(0 if ok and rings else 1)
