/*
 * A harness that runs one RDP command list through angrylion-rdp-plus and
 * writes RDRAM back out. It is Reticle's own code; angrylion-rdp-plus is
 * not in this repository, and `tools/n64_angrylion_fetch.sh` fetches it
 * and builds this file against it in the per-user cache.
 *
 * Only the renderer's public interface is used: `core/n64video.h` (the
 * configuration, `n64video_init`, `n64video_process_list`,
 * `n64video_close`) and `core/msg.h`, which a front end provides. Nothing
 * of its implementation was read to write this (docs/n64.md §8.3).
 *
 *   alp-harness IN OUT
 *
 * IN is, every number big-endian:
 *
 *   "RDPW"                 magic
 *   u32 segments           then for each segment:
 *   u32 addr, u32 len      where it goes in RDRAM, and how long it is
 *   len bytes              its bytes as the console has them (first byte
 *                          at addr); RDRAM is zero elsewhere
 *   u32 runs               then for each run:
 *   u32 start, u32 end     what is written to DP_START and then DP_END
 *   u32 addr, u32 len      the part of RDRAM to write out afterwards
 *
 * A run whose start is 0xFFFFFFFF writes only DP_END: the list goes on
 * from DP_CURRENT, as the part does when END is moved with no new START.
 * A run whose start is 0xFFFFFFFE is not a list: it fills the output
 * region with its `end` as 32-bit words, as a processor clearing a
 * framebuffer would (the ninth bits, which the renderer keeps to itself,
 * are not touched).
 *
 * OUT is those `len` bytes of RDRAM after every run.
 *
 * The ninth bits are not in OUT: the renderer keeps them to itself and
 * its interface has no way to read them.
 *
 * Exit status: 0, or 2 for bad input, or 3 when the renderer reported an
 * error through msg_error (the message is on stderr).
 */

#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "core/msg.h"
#include "core/n64video.h"

static int errors;

void msg_error(const char *err, ...)
{
    va_list ap;
    va_start(ap, err);
    fputs("angrylion error: ", stderr);
    vfprintf(stderr, err, ap);
    fputc('\n', stderr);
    va_end(ap);
    errors++;
}

void msg_warning(const char *err, ...)
{
    va_list ap;
    va_start(ap, err);
    fputs("angrylion warning: ", stderr);
    vfprintf(stderr, err, ap);
    fputc('\n', stderr);
    va_end(ap);
}

void msg_debug(const char *err, ...)
{
    (void)err;
}

static uint32_t mi_intr;
static void mi_intr_cb(void) {}

static uint32_t be32(const uint8_t *p)
{
    return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
}

int main(int argc, char **argv)
{
    if (argc != 3) {
        fprintf(stderr, "usage: %s IN OUT\n", argv[0]);
        return 2;
    }
    FILE *f = fopen(argv[1], "rb");
    if (!f) {
        perror(argv[1]);
        return 2;
    }
    fseek(f, 0, SEEK_END);
    long len = ftell(f);
    fseek(f, 0, SEEK_SET);
    uint8_t *in = malloc((size_t)len);
    if (!in || fread(in, 1, (size_t)len, f) != (size_t)len) {
        fprintf(stderr, "cannot read %s\n", argv[1]);
        return 2;
    }
    fclose(f);
    if (len < 8 || memcmp(in, "RDPW", 4) != 0) {
        fprintf(stderr, "%s: not a harness input\n", argv[1]);
        return 2;
    }
    const uint8_t *p = in + 4;
    const uint8_t *last = in + len;
#define NEED(n)                                                      \
    do {                                                             \
        if ((size_t)(last - p) < (size_t)(n)) {                      \
            fprintf(stderr, "%s: the input ends early\n", argv[1]); \
            return 2;                                                \
        }                                                            \
    } while (0)

    /* RDRAM as a front end hands it over: 32-bit words in the host's
     * order, so the console's byte a is the host's byte a ^ 3 on a
     * little-endian host (core/common.h's BYTE_ADDR_XOR). */
    uint8_t *rdram = calloc(RDRAM_MAX_SIZE, 1);
    static uint8_t dmem[0x1000];
    if (!rdram)
        return 2;
    NEED(4);
    uint32_t segments = be32(p);
    p += 4;
    for (uint32_t i = 0; i < segments; i++) {
        NEED(8);
        uint32_t addr = be32(p), n = be32(p + 4);
        p += 8;
        NEED(n);
        if (addr > RDRAM_MAX_SIZE || n > RDRAM_MAX_SIZE - addr) {
            fprintf(stderr, "%s: a segment outside RDRAM\n", argv[1]);
            return 2;
        }
        for (uint32_t a = 0; a < n; a++)
            rdram[(addr + a) ^ 3] = p[a];
        p += n;
    }
    NEED(4);
    uint32_t runs = be32(p);
    p += 4;
    NEED(8ULL * runs + 8);
    const uint8_t *run = p;
    p += 8ULL * runs;
    uint32_t out_addr = be32(p), out_len = be32(p + 4);
    if (out_addr > RDRAM_MAX_SIZE || out_len > RDRAM_MAX_SIZE - out_addr) {
        fprintf(stderr, "%s: the output is outside RDRAM\n", argv[1]);
        return 2;
    }

    static uint32_t dp[DP_NUM_REG];
    static uint32_t vi[VI_NUM_REG];
    static uint32_t *dp_ptr[DP_NUM_REG];
    static uint32_t *vi_ptr[VI_NUM_REG];
    for (int i = 0; i < DP_NUM_REG; i++)
        dp_ptr[i] = &dp[i];
    for (int i = 0; i < VI_NUM_REG; i++)
        vi_ptr[i] = &vi[i];

    struct n64video_config config;
    n64video_config_init(&config);
    config.gfx.rdram = rdram;
    config.gfx.rdram_size = RDRAM_MAX_SIZE;
    config.gfx.dmem = dmem;
    config.gfx.vi_reg = vi_ptr;
    config.gfx.dp_reg = dp_ptr;
    config.gfx.mi_intr_reg = &mi_intr;
    config.gfx.mi_intr_cb = mi_intr_cb;
    config.parallel = false;
    config.num_workers = 1;
    n64video_init(&config);

    for (uint32_t r = 0; r < runs; r++) {
        uint32_t start = be32(run + 8 * r);
        uint32_t end = be32(run + 8 * r + 4);
        if (start == 0xFFFFFFFEu) {
            for (uint32_t a = 0; a < out_len; a++)
                rdram[(out_addr + a) ^ 3] = (uint8_t)(end >> (24 - 8 * (a & 3)));
            continue;
        }
        if (start != 0xFFFFFFFFu) {
            dp[DP_START] = start & 0xFFFFF8;
            dp[DP_CURRENT] = start & 0xFFFFF8;
        }
        dp[DP_END] = end & 0xFFFFF8;
        dp[DP_STATUS] = 0;
        n64video_process_list();
    }
    n64video_close();

    uint8_t *out = malloc(out_len ? out_len : 1);
    if (!out)
        return 2;
    for (uint32_t a = 0; a < out_len; a++)
        out[a] = rdram[(out_addr + a) ^ 3];
    FILE *o = fopen(argv[2], "wb");
    if (!o || fwrite(out, 1, out_len, o) != out_len || fclose(o) != 0) {
        perror(argv[2]);
        return 2;
    }
    return errors ? 3 : 0;
}
