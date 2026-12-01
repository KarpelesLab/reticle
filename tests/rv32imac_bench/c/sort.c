/* Sorts 100 pseudo-random words three ways (insertion sort, heap sort
   and a recursive quicksort) and checks each result is ordered, is a
   permutation of its input by sum and exclusive-or, and agrees with the
   others. */
#include "bench.h"

#define N 100

static int input[N], a[N], b[N], c[N];

static void insertion(int *v, int n)
{
    for (int i = 1; i < n; i++) {
        int x = v[i], j = i;
        while (j > 0 && v[j - 1] > x) {
            v[j] = v[j - 1];
            j--;
        }
        v[j] = x;
    }
}

static void sift(int *v, int root, int n)
{
    for (;;) {
        int child = 2 * root + 1;
        if (child >= n)
            return;
        if (child + 1 < n && v[child + 1] > v[child])
            child++;
        if (v[root] >= v[child])
            return;
        int t = v[root];
        v[root] = v[child];
        v[child] = t;
        root = child;
    }
}

static void heap(int *v, int n)
{
    for (int i = n / 2 - 1; i >= 0; i--)
        sift(v, i, n);
    for (int i = n - 1; i > 0; i--) {
        int t = v[0];
        v[0] = v[i];
        v[i] = t;
        sift(v, 0, i);
    }
}

static void quick(int *v, int lo, int hi)
{
    if (lo >= hi)
        return;
    int pivot = v[(lo + hi) / 2], i = lo, j = hi;
    while (i <= j) {
        while (v[i] < pivot)
            i++;
        while (v[j] > pivot)
            j--;
        if (i <= j) {
            int t = v[i];
            v[i] = v[j];
            v[j] = t;
            i++;
            j--;
        }
    }
    quick(v, lo, j);
    quick(v, i, hi);
}

int main(void)
{
    unsigned int sum = 0, mix = 0;
    for (int i = 0; i < N; i++) {
        /* Magnitudes from 32 bits down to 20, both signs. */
        unsigned int raw = rng_next() >> (i % 13);
        input[i] = (i & 1) ? (int)raw : (int)(0u - raw);
        a[i] = b[i] = c[i] = input[i];
        sum += (unsigned int)input[i];
        mix ^= (unsigned int)input[i];
    }
    insertion(a, N);
    heap(b, N);
    quick(c, 0, N - 1);
    unsigned int s = 0, m = 0, digest = 0;
    for (int i = 0; i < N; i++) {
        if (i && a[i - 1] > a[i])
            return 1;
        if (a[i] != b[i] || a[i] != c[i])
            return 2;
        s += (unsigned int)a[i];
        m ^= (unsigned int)a[i];
        digest = digest * 31 + (unsigned int)a[i];
    }
    if (s != sum || m != mix)
        return 3;
    put_line("sorted", digest);
    return 0;
}
