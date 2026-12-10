#!/usr/bin/env python3
"""NIST SP 800-90B section 4.4 cutoffs for a binary noise source, and the
section 3.1.5.1.2 Output_Entropy of SHA-256 over n_in raw samples.

    cutoffs.py [ALPHA_LOG2]      (default 40: alpha = 2^-40)

Prints the Repetition Count and Adaptive Proportion (W = 1024) cutoffs
for a range of H, the document's Table 2 (alpha = 2^-20) beside its
printed values, and SHA-256's credited output entropy for one to four
512-sample blocks. No third-party package.
"""
import math
import sys


def rct(h, alpha_log2):
    """Section 4.4.1: C = 1 + ceil(-log2(alpha) / H)."""
    return 1 + math.ceil(alpha_log2 / h)


def apt(h, w, alpha_log2):
    """Section 4.4.2: C = 1 + CRITBINOM(W, 2^-H, 1 - alpha), CRITBINOM(n,
    p, a) the smallest k whose binomial CDF reaches a."""
    p = 2.0 ** (-h)
    alpha = 2.0 ** (-alpha_log2)
    cdf = 0.0
    for k in range(w + 1):
        cdf += math.exp(math.lgamma(w + 1) - math.lgamma(k + 1) - math.lgamma(w - k + 1)
                        + (k * math.log(p) if k else 0.0)
                        + ((w - k) * math.log1p(-p) if w - k else 0.0))
        if cdf >= 1 - alpha:
            return 1 + k
    return w + 1


def output_entropy(n_in, n_out, nw, h_in):
    """Section 3.1.5.1.2, in base-2 logarithms (2^n_in overflows a float)."""
    n = min(n_out, nw)
    lp_high = -h_in
    lp_low = math.log2(-math.expm1(-h_in * math.log(2))) - n_in
    a = (n_in - n) + lp_low
    psi = math.log2(2 ** (a - lp_high) + 1) + lp_high if a - lp_high < 1000 else a
    lu = (n_in - n) + math.log2(1 + math.sqrt(2 * n * math.log(2)) * 2 ** (-(n_in - n) / 2))
    omega = lu + lp_low
    return -max(psi, omega)


if __name__ == "__main__":
    alpha_log2 = int(sys.argv[1]) if len(sys.argv) > 1 else 40
    print(f"alpha = 2^-{alpha_log2}")
    for h in [0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0]:
        print(f"  H {h}: RCT C {rct(h, alpha_log2)}, APT C {apt(h, 1024, alpha_log2)}")
    print("SP 800-90B Table 2 (binary, alpha = 2^-20):")
    for h, printed in [(0.2, 941), (0.4, 840), (0.6, 748), (0.8, 664), (1.0, 589)]:
        got = apt(h, 1024, 20)
        print(f"  H {h}: {got}, the document {printed}{'' if got == printed else '  DIFFERS'}")
    print("SHA-256 output entropy, bits of 256:")
    for blocks in [1, 2, 3, 4]:
        n_in = 512 * blocks
        row = ", ".join(f"H {h}: {output_entropy(n_in, 256, 256, n_in * h):.1f}"
                        for h in [0.3, 0.5, 0.625, 0.8])
        print(f"  {blocks} block(s), {n_in} samples: {row}")
