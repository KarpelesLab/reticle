"""NIST SP 800-90B section 4.4 cutoffs for a binary noise source, and the
section 3.1.5.1.2 Output_Entropy of SHA-256 over n_in raw bits."""
import math
from fractions import Fraction
import sys

ALPHA_LOG2 = 20  # alpha = 2^-20


def rct(h):
    return 1 + math.ceil(ALPHA_LOG2 / h)


def apt(h, w):
    # smallest C with Pr(B >= C) <= alpha, B ~ Binomial(W-1? no: W, p)
    # SP 800-90B: C = 1 + CRITBINOM(W, 2^-h, 1 - alpha), CRITBINOM(n,p,a) is
    # the smallest k with CDF(k) >= a.
    p = 2.0 ** (-h)
    alpha = 2.0 ** (-ALPHA_LOG2)
    # exact-ish CDF via log-space terms
    logs = [math.lgamma(w + 1) - math.lgamma(k + 1) - math.lgamma(w - k + 1)
            + (k * math.log(p) if k else 0.0)
            + ((w - k) * math.log1p(-p) if w - k else 0.0) for k in range(w + 1)]
    cdf = 0.0
    for k in range(w + 1):
        cdf += math.exp(logs[k])
        if cdf >= 1 - alpha:
            return 1 + k
    return w + 1


def output_entropy(n_in, n_out, nw, h_in):
    # Done with big integers / logs to avoid overflow.
    n = min(n_out, nw)
    # P_high = 2^-h_in, P_low = (1 - P_high) / (2^n_in - 1)
    # psi = 2^(n_in - n) P_low + P_high
    # U = 2^(n_in - n) + sqrt(2 n 2^(n_in - n) ln 2); omega = U P_low
    lp_high = -h_in
    # log2 P_low ~= log2(1 - P_high) - n_in  (2^n_in - 1 ~ 2^n_in)
    lp_low = math.log2(-math.expm1(-h_in * math.log(2))) - n_in if h_in < 1000 else -n_in
    a = (n_in - n) + lp_low
    psi = math.log2(2 ** (a - lp_high) + 1) + lp_high if a - lp_high < 1000 else a
    lu = (n_in - n) + math.log2(1 + math.sqrt(2 * n * math.log(2)) * 2 ** (-(n_in - n) / 2))
    omega = lu + lp_low
    return -max(psi, omega)


if __name__ == "__main__":
    for h in [0.1, 0.2, 0.25, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0]:
        print(f"H={h}: RCT C={rct(h)}  APT(W=1024) C={apt(h, 1024)}")
    for h in [0.2, 0.4, 0.5, 0.6, 0.8, 0.9, 0.95, 1.0]:
        print(f"Table2 check H={h}: {apt(h, 1024)}")
    for blocks in [1, 2, 3, 4]:
        for h in [0.2, 0.3, 0.5, 0.625, 0.8, 1.0]:
            n_in = 512 * blocks
            print(f"blocks={blocks} h={h}: h_in={n_in*h:.0f} h_out={output_entropy(n_in, 256, 256, n_in*h):.3f}")
