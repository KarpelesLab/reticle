#!/usr/bin/env python3
"""The NIST SP 800-90B (January 2018) section 6.3 min-entropy estimators,
written from the document for ip/crypto/trng's raw samples.

No third-party package. Each estimator is the document's numbered steps,
with the document's parameters as defaults and smaller ones accepted so
that `--self-test` can run it on the document's own worked example and
compare with the answer the document prints. Where an example's printed
arithmetic disagrees with itself, the self-test says which number it
holds the code to.

Usage:
    sp800_90b.py FILE [--bits | --bytes] [--limit N]
        FILE is the samples: with --bits (the default) a file of bytes
        each holding eight one-bit samples, the earliest in bit 0, as
        trng_capture.py writes them; with --bytes one sample per byte.
    sp800_90b.py --self-test
    sp800_90b.py --restart FILE ROWS COLS H_I
        section 3.1.4's restart test on a matrix trng_capture.py's
        `restart` wrote, against the initial estimate H_I.

Prints each estimate and their minimum, which is SP 800-90B section 6.2's
non-IID assessment of the min-entropy per sample. Only the estimators are
here, and section 3.1.4's restart test (--restart); the IID tests of
section 5 are not, so the data is always taken down the non-IID track.
"""

import math
import sys

Z = 2.576  # Z(1 - 0.005)


def upper(p_hat, n):
    """The 99 % upper bound of a proportion, as section 6.3.1 step 2."""
    if n <= 1:
        return 1.0
    return min(1.0, p_hat + Z * math.sqrt(p_hat * (1 - p_hat) / (n - 1)))


# ---------------------------------------------------------------- 6.3.1

def mcv(s):
    counts = {}
    for x in s:
        counts[x] = counts.get(x, 0) + 1
    p_hat = max(counts.values()) / len(s)
    return -math.log2(upper(p_hat, len(s)))


# ---------------------------------------------------------------- 6.3.2

def f_inv_z(q):
    """F(1/z) at z = 1/q: Gamma(3, z) z^-3 e^z, by the continued fraction
    of appendix G.1.1 (DLMF 8.9.2 for Gamma(a, z) with a = 3), evaluated
    from the bottom."""
    z = 1.0 / q
    # Gamma(a,z) e^z z^-a = 1/(z + (1-a)/(1 + 1/(z + (2-a)/(1 + 2/(z + ...
    a = 3.0
    depth = 400
    tail = z
    for k in range(depth, 0, -1):
        tail = z + (k - a) / (1 + k / tail)
    return 1.0 / tail


def collision(s):
    assert set(s) <= {0, 1}, "binary only"
    t = []
    index = 0
    L = len(s)
    while index < L:
        seen = set()
        j = index
        found = False
        while j < L:
            if s[j] in seen:
                found = True
                break
            seen.add(s[j])
            j += 1
        if not found:
            break
        t.append(j - index + 1)
        index = j + 1
    v = len(t)
    mean = sum(t) / v
    sd = math.sqrt(sum((x - mean) ** 2 for x in t) / (v - 1))
    x1 = mean - Z * sd / math.sqrt(v)

    def expected(p):
        q = 1 - p
        return (p * q ** -2 * (1 + 0.5 * (1 / p - 1 / q)) * f_inv_z(q)
                - p / q * 0.5 * (1 / p - 1 / q))

    lo, hi = 0.5, 1.0
    # expected() falls from 2.5 at p = 1/2 towards 2 at p = 1.
    if not (expected(hi - 1e-12) <= x1 <= expected(lo)):
        return 1.0
    for _ in range(100):
        mid = (lo + hi) / 2
        if expected(mid) > x1:
            lo = mid
        else:
            hi = mid
    return -math.log2((lo + hi) / 2)


# ---------------------------------------------------------------- 6.3.3

def markov(s):
    assert set(s) <= {0, 1}, "binary only"
    L = len(s)
    p0 = s.count(0) / L
    p1 = 1 - p0
    n = {(a, b): 0 for a in (0, 1) for b in (0, 1)}
    for a, b in zip(s, s[1:]):
        n[(a, b)] += 1

    def ratio(a, b):
        den = n[(a, 0)] + n[(a, 1)]
        return n[(a, b)] / den if den else 0.0

    t = {(a, b): ratio(a, b) for a in (0, 1) for b in (0, 1)}

    def lg(x):
        return math.log2(x) if x > 0 else -math.inf

    cands = [
        lg(p0) + 127 * lg(t[(0, 0)]),
        lg(p0) + 64 * lg(t[(0, 1)]) + 63 * lg(t[(1, 0)]),
        lg(p0) + lg(t[(0, 1)]) + 126 * lg(t[(1, 1)]),
        lg(p1) + lg(t[(1, 0)]) + 126 * lg(t[(0, 0)]),
        lg(p1) + 64 * lg(t[(1, 0)]) + 63 * lg(t[(0, 1)]),
        lg(p1) + 127 * lg(t[(1, 1)]),
    ]
    return min(-max(cands) / 128, 1.0)


# ---------------------------------------------------------------- 6.3.4

def compression(s, b=6, d=1000):
    assert set(s) <= {0, 1}, "binary only"
    blocks = []
    for i in range(len(s) // b):
        v = 0
        for x in s[i * b:(i + 1) * b]:
            v = (v << 1) | x
        blocks.append(v)
    nb = len(blocks)
    v = nb - d
    dic = [0] * (1 << b)
    for i in range(1, d + 1):
        dic[blocks[i - 1]] = i
    D = []
    for i in range(d + 1, nb + 1):
        x = blocks[i - 1]
        D.append(i - dic[x] if dic[x] else i)
        dic[x] = i
    logs = [math.log2(x) for x in D]
    mean = sum(logs) / v
    c = 0.5907
    sd = c * math.sqrt(sum(x * x for x in logs) / (v - 1) - mean * mean)
    x1 = mean - Z * sd / math.sqrt(v)

    def G(z):
        # (1/v) sum_{t=d+1}^{nb} sum_{u=1}^{t} log2(u) F(z, t, u), with
        # F = z^2 (1-z)^(u-1) for u < t and z (1-z)^(t-1) for u = t; the
        # inner sum's u < t part accumulated as t grows.
        total = 0.0
        acc = 0.0           # sum_{u=1}^{t-1} log2(u) (1-z)^(u-1)
        pw = 1.0            # (1-z)^(t-1)
        for t in range(1, nb + 1):
            if t > d:
                total += z * z * acc + z * math.log2(t) * pw
            acc += math.log2(t) * pw
            pw *= (1 - z)
        return total / v

    def expected(p):
        q = (1 - p) / (2 ** b - 1)
        return G(p) + (2 ** b - 1) * G(q)

    lo, hi = 2.0 ** -b, 1.0
    if not (expected(hi) <= x1 <= expected(lo)):
        return 1.0
    for _ in range(60):
        mid = (lo + hi) / 2
        if expected(mid) > x1:
            lo = mid
        else:
            hi = mid
    return -math.log2((lo + hi) / 2) / b


# ------------------------------------------------------- 6.3.5, 6.3.6

def tuple_counts(s, w):
    counts = {}
    if w <= 60 and set(s) <= {0, 1}:
        mask = (1 << w) - 1
        v = 0
        for i, x in enumerate(s):
            v = ((v << 1) | x) & mask
            if i >= w - 1:
                counts[v] = counts.get(v, 0) + 1
    else:
        for i in range(len(s) - w + 1):
            k = tuple(s[i:i + w])
            counts[k] = counts.get(k, 0) + 1
    return counts


def t_tuple(s, cutoff=35):
    L = len(s)
    q = []
    w = 1
    while True:
        m = max(tuple_counts(s, w).values())
        if m < cutoff:
            break
        q.append(m)
        w += 1
    p_max = max((q[i - 1] / (L - i + 1)) ** (1 / i) for i in range(1, len(q) + 1))
    return -math.log2(upper(p_max, L))


def lrs(s, cutoff=35):
    L = len(s)
    u = 1
    while max(tuple_counts(s, u).values()) >= cutoff:
        u += 1
    w = u
    p_hat = 0.0
    found = False
    while True:
        counts = tuple_counts(s, w)
        if max(counts.values()) < 2:
            break
        found = True
        n = L - w + 1
        pw = sum(c * (c - 1) / 2 for c in counts.values()) / (n * (n - 1) / 2)
        p_hat = max(p_hat, pw ** (1 / w))
        w += 1
    if not found:
        return None  # v < u: "this estimate cannot be computed"
    return -math.log2(upper(p_hat, L))


# ------------------------------------------------- the predictors' end

def p_local(r, n):
    """Solves 0.99 = (1 - p x) / ((r + 1 - r x) q) * 1 / x^(n+1), x = x10,
    for p by bisection, in logarithms."""
    def rhs_log(p):
        q = 1 - p
        x = 1.0
        for _ in range(10):
            x = 1 + q * p ** r * x ** (r + 1)
        num = 1 - p * x
        den = (r + 1 - r * x) * q
        if num <= 0 or den <= 0:
            return -math.inf
        return math.log(num) - math.log(den) - (n + 1) * math.log(x)

    target = math.log(0.99)
    lo, hi = 0.0, 1.0 - 1e-12
    # rhs falls as p grows.
    for _ in range(100):
        mid = (lo + hi) / 2
        if rhs_log(mid) > target:
            lo = mid
        else:
            hi = mid
    return (lo + hi) / 2


def predictor_result(correct, k):
    n = len(correct)
    c = sum(correct)
    pg = c / n
    pg1 = 1 - 0.01 ** (1 / n) if c == 0 else upper(pg, n)
    run = best = 0
    for x in correct:
        run = run + 1 if x else 0
        best = max(best, run)
    pl = p_local(best + 1, n)
    return -math.log2(max(pg1, pl, 1 / k))


# ---------------------------------------------------------------- 6.3.7

def multi_mcw(s, windows=(63, 255, 1023, 4095), k=None):
    k = k or len(set(s))
    L = len(s)
    w1 = windows[0]
    counts = [dict() for _ in windows]
    last_seen = {}
    score = [0] * len(windows)
    winner = 0
    correct = []
    for i in range(L):          # i is the 0-based index of s_{i+1}
        if i >= w1:
            freq = []
            for j, w in enumerate(windows):
                if i >= w:
                    cj = counts[j]
                    top = max(cj.values())
                    tied = [x for x, c in cj.items() if c == top]
                    freq.append(max(tied, key=lambda x: last_seen[x]))
                else:
                    freq.append(None)
            correct.append(1 if freq[winner] == s[i] else 0)
            for j in range(len(windows)):
                if freq[j] == s[i]:
                    score[j] += 1
                    if score[j] >= score[winner]:
                        winner = j
        # slide the windows over s_{i+1}
        for j, w in enumerate(windows):
            cj = counts[j]
            cj[s[i]] = cj.get(s[i], 0) + 1
            if i >= w:
                old = s[i - w]
                cj[old] -= 1
                if cj[old] == 0:
                    del cj[old]
        last_seen[s[i]] = i
    return predictor_result(correct, k)


# ---------------------------------------------------------------- 6.3.8

def lag(s, D=128, k=None):
    k = k or len(set(s))
    score = [0] * D
    winner = 0
    correct = []
    for i in range(1, len(s)):
        x = s[i]
        pred = s[i - 1 - winner] if winner < i else None
        correct.append(1 if pred == x else 0)
        top = min(D, i)
        for d in range(top):
            if s[i - 1 - d] == x:
                score[d] += 1
                if score[d] >= score[winner]:
                    winner = d
    return predictor_result(correct, k)


# ---------------------------------------------------------------- 6.3.9

def multi_mmc(s, D=16, max_entries=100000, k=None):
    k = k or len(set(s))
    L = len(s)
    models = [dict() for _ in range(D)]
    entries = [0] * D
    score = [0] * D
    winner = 0
    correct = []
    for i in range(2, L):       # 0-based: predicts s[i]
        # 4a: the transition into s[i-1]
        for d in range(1, D + 1):
            if d < i:           # d < (i+1) - 1 in the document's 1-based i
                ctx = tuple(s[i - d - 1:i - 1])
                m = models[d - 1]
                row = m.get(ctx)
                y = s[i - 1]
                if row is not None and y in row:
                    row[y] += 1
                elif entries[d - 1] < max_entries:
                    if row is None:
                        row = m[ctx] = {}
                    row[y] = 1
                    entries[d - 1] += 1
        # 4b: the predictions
        sub = [None] * D
        for d in range(1, D + 1):
            if d <= i:          # d < (i+1)
                row = models[d - 1].get(tuple(s[i - d:i]))
                if row:
                    top = max(row.values())
                    sub[d - 1] = max(y for y, c in row.items() if c == top)
        correct.append(1 if sub[winner] == s[i] else 0)
        for d in range(D):
            if sub[d] == s[i]:
                score[d] += 1
                if score[d] >= score[winner]:
                    winner = d
    return predictor_result(correct, k)


# --------------------------------------------------------------- 6.3.10

def lz78y(s, B=16, max_dict=65536, k=None):
    k = k or len(set(s))
    L = len(s)
    dic = {}
    size = 0
    correct = []
    for i in range(B + 1, L):   # 0-based: predicts s[i]
        for j in range(B, 0, -1):
            ctx = tuple(s[i - j - 1:i - 1])
            row = dic.get(ctx)
            if row is None and size < max_dict:
                row = dic[ctx] = {}
                size += 1
            if row is not None:
                y = s[i - 1]
                row[y] = row.get(y, 0) + 1
        pred, maxcount = None, 0
        for j in range(B, 0, -1):
            row = dic.get(tuple(s[i - j:i]))
            if row:
                top = max(row.values())
                y = max(y for y, c in row.items() if c == top)
                if row[y] > maxcount:
                    pred, maxcount = y, row[y]
        correct.append(1 if pred == s[i] else 0)
    return predictor_result(correct, k)


# -------------------------------------------------------------- driver

ESTIMATORS = [
    ("Most Common Value (6.3.1)", mcv, False),
    ("Collision (6.3.2)", collision, True),
    ("Markov (6.3.3)", markov, True),
    ("Compression (6.3.4)", compression, True),
    ("t-Tuple (6.3.5)", t_tuple, False),
    ("LRS (6.3.6)", lrs, False),
    ("MultiMCW (6.3.7)", multi_mcw, False),
    ("Lag (6.3.8)", lag, False),
    ("MultiMMC (6.3.9)", multi_mmc, False),
    ("LZ78Y (6.3.10)", lz78y, False),
]


def assess(s, out=print, only=None):
    results = {}
    binary = set(s) <= {0, 1}
    for name, fn, binary_only in ESTIMATORS:
        if only and not any(o.lower() in name.lower() for o in only):
            continue
        if binary_only and not binary:
            continue
        h = fn(s)
        results[name] = h
        out(f"  {name:28s} {'cannot be computed' if h is None else f'{h:.6f}'}")
    vals = [h for h in results.values() if h is not None]
    h = min(vals) if vals else None
    if h is not None:
        out(f"  {'minimum: H per sample':28s} {h:.6f}")
    return h, results


def self_test():
    """The document's own examples, each with the parameters its text
    says it uses for the example."""
    ok = True

    def check(name, got, want, tol=0.002):
        nonlocal ok
        good = got is not None and abs(got - want) <= tol
        ok &= good
        print(f"  {name:12s} {got if got is None else round(got, 4)!s:>8} "
              f"document {want}  {'ok' if good else 'DIFFERS'}")

    s40 = [1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 0, 1, 0, 1, 0, 1, 1, 1, 0, 0,
           1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 1, 0, 1, 0, 1, 0, 1, 1, 1, 0]
    s48 = s40 + [1, 1, 1, 0, 0, 0, 1, 1]
    s21 = [2, 2, 0, 1, 0, 2, 0, 1, 2, 1, 2, 0, 1, 2, 1, 0, 0, 1, 0, 0, 0]
    # 6.3.1: the text computes p_u = 0.6895 and then takes -log2(0.6822);
    # -log2(0.6895) is 0.5364, -log2(0.6822) is 0.5517 and is what it
    # prints as 0.5363 -- the printed result matches p_u = 0.6895, so
    # that is the number held to.
    check("MCV", mcv([0, 1, 1, 2, 0, 1, 2, 2, 0, 1, 0, 1, 1, 0, 2, 2, 1, 0, 2, 1]), 0.5363)
    check("Collision", collision(s40), 0.4483)
    check("Markov", markov(s40), 0.761)
    check("Compression", compression(s48, d=4), 0.1345)
    check("t-Tuple", t_tuple(s21, cutoff=3), 0.273)
    check("LRS", lrs(s21, cutoff=3), 0.6146)
    check("MultiMCW", multi_mcw([1, 2, 1, 0, 2, 1, 1, 2, 2, 0, 0, 0],
                                windows=(3, 5, 7, 9), k=3), 0.3908)
    check("Lag", lag([2, 1, 3, 2, 1, 3, 1, 3, 1, 2], D=3, k=3), 0.735)
    check("MultiMMC", multi_mmc([2, 1, 3, 2, 1, 3, 1, 3, 1], D=3, k=3), 0.0755)
    check("LZ78Y", lz78y([2, 1, 3, 2, 1, 3, 1, 3, 1, 2, 1, 3, 2], B=4, k=3), 0.0191)
    # Appendix G.2, Table 3: P_local at L = 1 000 000. The table's second
    # column has lost a label: after r = 49 (0.7040) it reads "55 0.7092,
    # 60 0.7328, ..., 155 0.8980", and those are this code's values for
    # r = 50, 55, ..., 150 -- the first column (r = 1..35) and the third
    # (r = 160..) agree with it at their printed labels. Checking r = 100
    # against the printed "100 0.8398" is what found it; 0.8398 is r = 95.
    for r, want in [(10, 0.1614), (20, 0.4088), (49, 0.7040), (50, 0.7092),
                    (95, 0.8398), (160, 0.9045), (1000, 0.9860)]:
        check(f"P_local r={r}", p_local(r, 1_000_000), want, tol=0.0006)
    return ok


def binomial_tail(n, p, x):
    """P(X >= x) for X ~ Binomial(n, p), summed in logarithms."""
    total = 0.0
    for j in range(x, n + 1):
        total += math.exp(math.lgamma(n + 1) - math.lgamma(j + 1) - math.lgamma(n - j + 1)
                          + j * math.log(p) + (n - j) * math.log1p(-p))
    return total


def restart_test(path, rows, cols, h_i):
    """SP 800-90B section 3.1.4: the sanity check of 3.1.4.3 on the rows x
    cols restart matrix in `path` (rows of cols one-bit samples, packed as
    trng_capture.py's `restart` writes them), then the estimators on the
    row and the column datasets (3.1.4.2)."""
    s = load(path)
    assert len(s) >= rows * cols, f"{len(s)} samples, not {rows} x {cols}"
    m = [s[r * cols:(r + 1) * cols] for r in range(rows)]
    xr = max(max(sum(row), cols - sum(row)) for row in m)
    colsum = [sum(m[r][c] for r in range(rows)) for c in range(cols)]
    xc = max(max(c, rows - c) for c in colsum)
    x_max = max(xr, xc)
    p = 2.0 ** -h_i
    tail = binomial_tail(max(rows, cols), p, x_max)
    print(f"restart matrix {rows} x {cols}, H_I = {h_i}")
    print(f"  sanity check: X_R {xr}, X_C {xc}, P(X >= {x_max}) = {tail:.3g} "
          f"against 0.000005: {'pass' if tail >= 5e-6 else 'FAIL'}")
    # How alike the restarts are, sample by sample: the most common
    # value's share of each column, which is 1.0 where every restart
    # gave the same sample at that position.
    shares = [max(c, rows - c) / rows for c in colsum]
    for j in [0, 1, 2, 3, 4, 5, 8, 16, 32, 64, 128, 256, 512, cols - 1]:
        if j < cols:
            print(f"  column {j:4d}: the most common value in {shares[j]:.3f} of the restarts")
    row_data = [x for row in m for x in row]
    col_data = [m[r][c] for c in range(cols) for r in range(rows)]
    print("  row dataset:")
    h_r, _ = assess(row_data, out=lambda t: print("  " + t))
    print("  column dataset:")
    h_c, _ = assess(col_data, out=lambda t: print("  " + t))
    ok = tail >= 5e-6 and min(h_r, h_c) >= h_i / 2
    print(f"  min(H_r, H_c) = {min(h_r, h_c):.6f}, half of H_I = {h_i / 2:.6f}: "
          f"{'pass' if ok else 'FAIL'}; assessment min(H_r, H_c, H_I) = "
          f"{min(h_r, h_c, h_i):.6f}")


def load(path, bits=True, limit=None):
    data = open(path, "rb").read()
    if bits:
        s = [(b >> k) & 1 for b in data for k in range(8)]
    else:
        s = list(data)
    return s[:limit] if limit else s


def main(argv):
    if "--self-test" in argv:
        print("SP 800-90B section 6.3 estimators against the document's examples:")
        sys.exit(0 if self_test() else 1)
    if "--restart" in argv:
        i = argv.index("--restart")
        restart_test(argv[i + 1], int(argv[i + 2]), int(argv[i + 3]), float(argv[i + 4]))
        return
    args = [a for a in argv if not a.startswith("--")]
    limit = None
    if "--limit" in argv:
        limit = int(argv[argv.index("--limit") + 1])
        args.remove(str(limit))
    only = None
    if "--only" in argv:
        only = argv[argv.index("--only") + 1].split(",")
        args.remove(argv[argv.index("--only") + 1])
    s = load(args[0], bits="--bytes" not in argv, limit=limit)
    ones = sum(s)
    print(f"{args[0]}: {len(s)} samples, {ones} ones ({ones / len(s):.4f})")
    assess(s, only=only)


if __name__ == "__main__":
    main(sys.argv[1:])
