// SPDX-License-Identifier: MIT
//
// album.c -- the photo album as a Linux user program: photographs decoded
// by the GPU's JPEG decoder into buffers of the gpu2d DRM driver, then
// zoomed, panned, crossfaded and scrolled on the driver's two overlay
// planes, one atomic commit a frame.
//
// It is sw/album.c (the bare-metal album) moved over the driver
// (sw/linux/gpu2d): what that program wrote into the GPU's registers and
// ring, this one asks of the kernel. `/init` of the kernel that
// `tools/rv64_soc_build.sh linux-album` builds, which
// tests/rv64_soc_linux_gpu.rs (`linux_shows_the_photo_album`) boots. A
// static RV64 program with no C library, built against that kernel's
// installed uapi headers. It:
//
//   1. opens /dev/dri/card0, checks that it is gpu2d and asks the driver
//      (GET_PARAM) for the decoders it set up and the largest picture
//      JPEG's slots hold; finds the CRTC, the connector, the mode and the
//      planes (a primary and two overlays, by their properties);
//   2. for each of the photographs /album/0.jpg and /album/1.jpg in turn:
//      finds its size in its frame header and chooses the reduced scale
//      as sw/album.c does (`choose_scale`); makes a buffer of the
//      driver's (a dumb buffer) the decoded size for its picture, with a
//      framebuffer of it, and then one for its stream, since the GPU
//      reads the bitstream from the display region;
//   3. before photo 0's decode, checks that the driver refuses decoder
//      commands it must refuse (`refusals`), and that a stream the
//      decoder itself refuses -- photo 0 at 1/1, when that is larger than
//      the slots hold -- comes back as EIO from WAIT, with the driver
//      resetting the GPU;
//   4. decodes the photograph at its scale into its buffer in one
//      submission -- DEC_START, DEC_WAIT, SET_DST, YUV_BLIT (BT.601 full
//      range, as JFIF is), DEC_RELEASE -- waits on its fence, and gives
//      the stream's buffer back before the next photograph's are made, so
//      that the pool can reuse its run of pages (the driver's README,
//      "Device tree", has the board's arithmetic);
//   5. shows the album, one configuration a frame (`frame_views` below, P
//      frames a phase), each an atomic commit with an event, read back
//      before the next commit:
//
//        frame 0   A on the lower overlay, as large as it covers the
//                  screen (`fit`, at most 1:1), centred;
//        phase 1   A zoomed in 2x while its centre moves;
//        phase 2   A panned at 2x, a sub-pixel step a frame;
//        phase 3   B on the upper overlay at 2x of its own fit, its alpha
//                  from 0 to 255: the crossfade;
//        phase 4   A off; B zoomed back out to its fit while it pans;
//        phase 5   the scroll: B leaves to the left and A comes in from
//                  the right, both moving their CRTC rectangles a step a
//                  frame; at the end A alone, as at frame 0.
//
//      The primary plane is off throughout; the driver shows the visible
//      overlays as the GPU's two layers over black. Every source
//      rectangle stays inside its picture, and every edge of a CRTC
//      rectangle that is on the screen is at an edge of its picture on a
//      doubleword of its buffer (the driver's rule: its README, "How a
//      plane becomes a layer");
//   6. prints the time each commit took to its event and the vertical
//      blankings between events, then `album: done`, and sleeps forever
//      holding the device, so that the last configuration stays up.
//
// Every step prints a line to the console (the 16550); a failure prints
// `album: error ...` and stops there. The test renders every
// configuration again from the decoded pictures with the GPU's reference
// renderer and holds the pixel stream to them; every constant and formula
// of `frame_views` is written again there.

#include <drm/drm.h>
#include <drm/drm_fourcc.h>
#include <drm/drm_mode.h>

#include "gpu2d_drm.h"

#define SYS_ioctl 29
#define SYS_openat 56
#define SYS_close 57
#define SYS_read 63
#define SYS_write 64
#define SYS_ppoll 73
#define SYS_clock_gettime 113
#define SYS_munmap 215
#define SYS_mmap 222

#define AT_FDCWD -100
#define O_RDONLY 0
#define O_RDWR 2
#define PROT_RW 3
#define MAP_SHARED 1
#define CLOCK_MONOTONIC 1
#define EIO 5
#define EINVAL 22

// Frames a phase: the test reads it from the `configurations` line.
#define P 4
#define PHOTOS 2

typedef unsigned long u64l;
typedef long long i64;
typedef unsigned long long u64;
typedef unsigned int u32;

static long sys6(long n, long a, long b, long c, long d, long e, long f)
{
	register long a0 __asm__("a0") = a;
	register long a1 __asm__("a1") = b;
	register long a2 __asm__("a2") = c;
	register long a3 __asm__("a3") = d;
	register long a4 __asm__("a4") = e;
	register long a5 __asm__("a5") = f;
	register long a7 __asm__("a7") = n;
	__asm__ volatile("ecall"
			 : "+r"(a0)
			 : "r"(a1), "r"(a2), "r"(a3), "r"(a4), "r"(a5), "r"(a7)
			 : "memory");
	return a0;
}

static long sys3(long n, long a, long b, long c)
{
	return sys6(n, a, b, c, 0, 0, 0);
}

// clang may emit calls to these for struct copies and zeroing.
void *memset(void *d, int c, unsigned long n)
{
	unsigned char *p = d;
	while (n--)
		*p++ = (unsigned char)c;
	return d;
}

void *memcpy(void *d, const void *s, unsigned long n)
{
	unsigned char *p = d;
	const unsigned char *q = s;
	while (n--)
		*p++ = *q++;
	return d;
}

// ---------------------------------------------------------------------------
// Printing
// ---------------------------------------------------------------------------

static char line[200];
static int len;

static void put(const char *s)
{
	while (*s && len < (int)sizeof line - 1)
		line[len++] = *s++;
}

static void putu(u64 v)
{
	char b[24];
	int n = 0;
	do {
		b[n++] = (char)('0' + v % 10);
		v /= 10;
	} while (v);
	while (n && len < (int)sizeof line - 1)
		line[len++] = b[--n];
}

static void puth(u64 v)
{
	char b[24];
	int n = 0;
	do {
		b[n++] = "0123456789abcdef"[v & 15];
		v >>= 4;
	} while (v);
	put("0x");
	while (n && len < (int)sizeof line - 1)
		line[len++] = b[--n];
}

static void end(void)
{
	line[len++] = '\n';
	sys3(SYS_write, 1, (long)line, len);
	len = 0;
}

static void sleep_forever(void)
{
	for (;;)
		sys6(SYS_ppoll, 0, 0, 0, 0, 0, 0);
}

static void fail(const char *what, long ret)
{
	len = 0;
	put("album: error ");
	put(what);
	put(": ");
	if (ret < 0) {
		put("errno ");
		putu((u64)-ret);
	} else {
		putu((u64)ret);
	}
	end();
	sleep_forever();
}

static long ioc(int fd, unsigned long req, void *arg)
{
	return sys3(SYS_ioctl, fd, (long)req, (long)arg);
}

static void must(long ret, const char *what)
{
	if (ret < 0)
		fail(what, ret);
}

static u64 now_ns(void)
{
	struct {
		long sec, nsec;
	} t;
	must(sys3(SYS_clock_gettime, CLOCK_MONOTONIC, (long)&t, 0), "clock_gettime");
	return (u64)t.sec * 1000000000ull + (u64)t.nsec;
}

// ---------------------------------------------------------------------------
// Commands (ip/video/gpu2d/README.md, "Commands", "The decoders")
// ---------------------------------------------------------------------------

#define OP_SET_DST 0x01
#define OP_DEC_START 0x10
#define OP_DEC_WAIT 0x11
#define OP_YUV_BLIT 0x12
#define OP_DEC_RELEASE 0x13
#define DEC_JPEG 0
#define DEC_LAST (1ull << 12)
#define DEC_SLOT (1ull << 11)
// YUV_BLIT's matrix [17:16]: 2 is BT.601 full range, JFIF's.
#define MATRIX_JFIF (2ull << 16)

static u64 cmds[32];
static int ncmd;

static u64 rect(int x, int y, int w, int h)
{
	return (u64)(x & 0xFFFF) | (u64)(y & 0xFFFF) << 16 | (u64)(w & 0xFFFF) << 32 |
	       (u64)(h & 0xFFFF) << 48;
}

static void dec_start(u32 dec, u32 scale, u64 at, u32 bytes, int last)
{
	cmds[ncmd++] = OP_DEC_START | (u64)dec << 8 | (last ? DEC_LAST : 0) | (u64)scale << 13 |
		       (at & 0xFFFFFFFFull) << 32;
	cmds[ncmd++] = bytes;
}

static long submit(int fd, u32 *fence)
{
	struct drm_gpu2d_submit s = {
		.commands = (u64)(u64l)cmds,
		.size = (u32)ncmd * 8,
	};
	long ret = ioc(fd, DRM_IOCTL_GPU2D_SUBMIT, &s);
	ncmd = 0;
	if (fence)
		*fence = s.fence;
	return ret;
}

static long wait_fence(int fd, u32 fence)
{
	struct drm_gpu2d_wait w = { .fence = fence, .timeout_ns = 4000000000ll };
	return ioc(fd, DRM_IOCTL_GPU2D_WAIT, &w);
}

static u64 param(int fd, u32 which)
{
	struct drm_gpu2d_get_param p = { .param = which };
	must(ioc(fd, DRM_IOCTL_GPU2D_GET_PARAM, &p), "GET_PARAM");
	return p.value;
}

// ---------------------------------------------------------------------------
// Buffers
// ---------------------------------------------------------------------------

struct buffer {
	u32 handle, fb, pitch, w, h;
	u64 size, address;
	unsigned char *map;
};

static void make_buffer(int fd, u32 w, u32 h, int with_fb, struct buffer *b)
{
	struct drm_mode_create_dumb c = { .width = w, .height = h, .bpp = 16 };
	must(ioc(fd, DRM_IOCTL_MODE_CREATE_DUMB, &c), "CREATE_DUMB");
	b->handle = c.handle;
	b->pitch = c.pitch;
	b->size = c.size;
	b->w = w;
	b->h = h;
	b->fb = 0;
	if (with_fb) {
		struct drm_mode_fb_cmd2 f = {
			.width = w,
			.height = h,
			.pixel_format = DRM_FORMAT_RGB565,
		};
		f.handles[0] = c.handle;
		f.pitches[0] = c.pitch;
		must(ioc(fd, DRM_IOCTL_MODE_ADDFB2, &f), "ADDFB2");
		b->fb = f.fb_id;
	}
	struct drm_gpu2d_gem_info g = { .handle = c.handle };
	must(ioc(fd, DRM_IOCTL_GPU2D_GEM_INFO, &g), "GPU2D_GEM_INFO");
	b->address = g.address;
	struct drm_mode_map_dumb md = { .handle = c.handle };
	must(ioc(fd, DRM_IOCTL_MODE_MAP_DUMB, &md), "MAP_DUMB");
	long map = sys6(SYS_mmap, 0, (long)c.size, PROT_RW, MAP_SHARED, fd, (long)md.offset);
	if (map < 0 && map > -4096)
		fail("mmap", map);
	b->map = (unsigned char *)map;
}

// Gives a buffer without a framebuffer back to the pool.
static void free_buffer(int fd, struct buffer *b)
{
	must(sys3(SYS_munmap, (long)b->map, (long)b->size, 0), "munmap");
	struct drm_mode_destroy_dumb d = { .handle = b->handle };
	must(ioc(fd, DRM_IOCTL_MODE_DESTROY_DUMB, &d), "DESTROY_DUMB");
	b->map = 0;
}

// ---------------------------------------------------------------------------
// The photographs
// ---------------------------------------------------------------------------

static unsigned char file[64 * 1024];

static u32 read_file(const char *path)
{
	long f = sys6(SYS_openat, AT_FDCWD, (long)path, O_RDONLY, 0, 0, 0);
	must(f, path);
	u32 n = 0;
	for (;;) {
		long got = sys3(SYS_read, f, (long)(file + n), (long)(sizeof file - n));
		must(got, "read");
		if (!got)
			break;
		n += (u32)got;
		if (n == sizeof file)
			fail("a photograph larger than the album reads", n);
	}
	sys3(SYS_close, f, 0, 0);
	return n;
}

// The size in the JPEG's frame header (SOF0, 1 or 2), as sw/gpu.h reads it.
static void jpeg_size(const unsigned char *s, u32 n, u32 *w, u32 *h)
{
	u32 i = 2;
	while (i + 9 <= n) {
		if (s[i] != 0xFF)
			fail("the JPEG's markers are not where they should be", i);
		unsigned char m = s[i + 1];
		u32 seg = (u32)s[i + 2] << 8 | s[i + 3];
		if (m == 0xC0 || m == 0xC1 || m == 0xC2) {
			*h = (u32)s[i + 5] << 8 | s[i + 6];
			*w = (u32)s[i + 7] << 8 | s[i + 8];
			return;
		}
		i += 2 + seg;
	}
	fail("no frame header in the JPEG", n);
}

// A dimension at scale s (1/2^s), as jpeg_dec writes it: ceil(n / 2^s).
static u32 scaled(u32 n, u32 s)
{
	return (n + (1u << s) - 1) >> s;
}

// sw/album.c's choose_scale: the smallest picture that still covers the
// screen (W x H) across or down at 1:1, then smaller still while the
// slots (LW x LH) cannot hold it.
static u32 choose_scale(u32 w, u32 h, u32 W, u32 H, u32 LW, u32 LH)
{
	u32 s = 0;
	while (s < 3 && (scaled(w, s + 1) >= W || scaled(h, s + 1) >= H))
		s++;
	while (s <= 3 && (scaled(w, s) > LW || scaled(h, s) > LH))
		s++;
	if (s > 3)
		fail("a photograph too large for the slots even at 1/8", w);
	return s;
}

struct photo {
	u32 w, h, bytes, scale, pw, ph;
	struct buffer stream, pic;
};

// One submission: the photograph's stream at `scale`, its picture blitted
// 1:1 into its buffer. With `scale` too small, the decoder refuses it.
static void decode_commands(const struct photo *p, u32 scale, u32 pw, u32 ph)
{
	dec_start(DEC_JPEG, scale, p->stream.address, p->bytes, 1);
	cmds[ncmd++] = OP_DEC_WAIT | (u64)DEC_JPEG << 8;
	cmds[ncmd++] = OP_SET_DST | (p->pic.address & 0xFFFFFFFFull) << 32;
	cmds[ncmd++] = (u64)p->pic.pitch | (u64)p->pw << 16 | (u64)p->ph << 32;
	cmds[ncmd++] = OP_YUV_BLIT | (u64)DEC_JPEG << 8 | MATRIX_JFIF;
	cmds[ncmd++] = rect(0, 0, (int)pw, (int)ph);
	cmds[ncmd++] = rect(0, 0, (int)pw, (int)ph);
	cmds[ncmd++] = OP_DEC_RELEASE | (u64)DEC_JPEG << 8;
}

// Submissions the driver must refuse (EINVAL), each against one of its
// rules for the decoder commands (gpu2d_drv.c, gpu2d_validate). Returns
// how many were refused, or fails naming the one that was not.
static int refusals(int fd, const struct photo *p, u32 decoders)
{
	int n = 0;
	long r;

#define REFUSED(what)                                   \
	do {                                            \
		r = submit(fd, 0);                      \
		if (r != -EINVAL)                       \
			fail(what " was not refused", r); \
		n++;                                    \
	} while (0)

	// A stream without LAST: its DEC_WAIT could wait for more forever.
	dec_start(DEC_JPEG, p->scale, p->stream.address, p->bytes, 0);
	REFUSED("a DEC_START without LAST");
	// A bitstream outside the display region: the start of RAM.
	dec_start(DEC_JPEG, p->scale, 0x80000000ull, p->bytes, 1);
	REFUSED("a bitstream outside the display region");
	// A bitstream running past the end of the region.
	dec_start(DEC_JPEG, p->scale, p->stream.address, 0x7FFFFFFF, 1);
	REFUSED("a bitstream past the display region");
	// A decoder that is not set up (H.264: not built here).
	if (!(decoders & 4)) {
		dec_start(2, 0, p->stream.address, p->bytes, 1);
		REFUSED("a decoder not set up");
	}
	// DEC_WAIT with no DEC_START before it in the submission.
	cmds[ncmd++] = OP_DEC_WAIT | (u64)DEC_JPEG << 8;
	cmds[ncmd++] = OP_DEC_RELEASE | (u64)DEC_JPEG << 8;
	REFUSED("a DEC_WAIT without a stream");
	// A picture taken and not given back by the end.
	dec_start(DEC_JPEG, p->scale, p->stream.address, p->bytes, 1);
	cmds[ncmd++] = OP_DEC_WAIT | (u64)DEC_JPEG << 8;
	REFUSED("a DEC_WAIT not released");
	// A slot named (SLOT set): the slots are the driver's.
	dec_start(DEC_JPEG, p->scale, p->stream.address, p->bytes, 1);
	cmds[ncmd++] = OP_DEC_WAIT | (u64)DEC_JPEG << 8;
	cmds[ncmd++] = OP_DEC_RELEASE | (u64)DEC_JPEG << 8 | DEC_SLOT;
	REFUSED("a DEC_RELEASE naming a slot");
	dec_start(DEC_JPEG, p->scale, p->stream.address, p->bytes, 1);
	cmds[ncmd++] = OP_DEC_WAIT | (u64)DEC_JPEG << 8;
	cmds[ncmd++] = OP_YUV_BLIT | (u64)DEC_JPEG << 8 | DEC_SLOT | MATRIX_JFIF;
	cmds[ncmd++] = rect(0, 0, 8, 8);
	cmds[ncmd++] = rect(0, 0, 8, 8);
	cmds[ncmd++] = OP_DEC_RELEASE | (u64)DEC_JPEG << 8;
	REFUSED("a YUV_BLIT naming a slot");
	// YUV_BLIT with no picture taken in the submission.
	cmds[ncmd++] = OP_YUV_BLIT | (u64)DEC_JPEG << 8 | MATRIX_JFIF;
	cmds[ncmd++] = rect(0, 0, 8, 8);
	cmds[ncmd++] = rect(0, 0, 8, 8);
	REFUSED("a YUV_BLIT without a picture");
#undef REFUSED
	return n;
}

// ---------------------------------------------------------------------------
// Planes
// ---------------------------------------------------------------------------

enum { FB_ID, CRTC_ID, SRC_X, SRC_Y, SRC_W, SRC_H, CRTC_X, CRTC_Y, CRTC_W, CRTC_H,
       ALPHA, TYPE, ZPOS, NPROPS };
static const char *const prop_name[NPROPS] = {
	"FB_ID", "CRTC_ID", "SRC_X", "SRC_Y", "SRC_W", "SRC_H", "CRTC_X",
	"CRTC_Y", "CRTC_W", "CRTC_H", "alpha", "type", "zpos",
};

struct plane {
	u32 id;
	u32 prop[NPROPS];
	u64 val[NPROPS];
};

static int same(const char *x, const char *y)
{
	while (*x && *x == *y) {
		x++;
		y++;
	}
	return *x == *y;
}

// Property names already asked for, by id: GETPROPERTY once each.
static u32 known_id[64];
static int known_which[64];
static int nknown;

static int which_prop(int fd, u32 id)
{
	for (int i = 0; i < nknown; i++)
		if (known_id[i] == id)
			return known_which[i];
	struct drm_mode_get_property p = { .prop_id = id };
	must(ioc(fd, DRM_IOCTL_MODE_GETPROPERTY, &p), "GETPROPERTY");
	int which = -1;
	for (int k = 0; k < NPROPS; k++)
		if (same(p.name, prop_name[k]))
			which = k;
	if (nknown < 64) {
		known_id[nknown] = id;
		known_which[nknown++] = which;
	}
	return which;
}

static void plane_props(int fd, u32 id, struct plane *p)
{
	u32 ids[48];
	u64 vals[48];
	struct drm_mode_obj_get_properties gp = {
		.props_ptr = (u64)(u64l)ids,
		.prop_values_ptr = (u64)(u64l)vals,
		.count_props = 48,
		.obj_id = id,
		.obj_type = DRM_MODE_OBJECT_PLANE,
	};
	must(ioc(fd, DRM_IOCTL_MODE_OBJ_GETPROPERTIES, &gp), "OBJ_GETPROPERTIES");
	memset(p, 0, sizeof *p);
	p->id = id;
	for (u32 i = 0; i < gp.count_props && i < 48; i++) {
		int k = which_prop(fd, ids[i]);
		if (k >= 0) {
			p->prop[k] = ids[i];
			p->val[k] = vals[i];
		}
	}
	for (int k = 0; k < NPROPS; k++)
		if (!p->prop[k] && k != ALPHA)
			fail("a plane without a property it needs", k);
}

static u32 a_objs[4], a_counts[4], a_props[48];
static u64 a_vals[48];
static u32 n_objs, n_props;

static void aset(u32 obj, u32 prop_id, u64 v)
{
	if (!n_objs || a_objs[n_objs - 1] != obj) {
		a_objs[n_objs] = obj;
		a_counts[n_objs++] = 0;
	}
	a_counts[n_objs - 1]++;
	a_props[n_props] = prop_id;
	a_vals[n_props++] = v;
}

static long acommit(int fd, u32 flags)
{
	struct drm_mode_atomic at = {
		.flags = flags,
		.count_objs = n_objs,
		.objs_ptr = (u64)(u64l)a_objs,
		.count_props_ptr = (u64)(u64l)a_counts,
		.props_ptr = (u64)(u64l)a_props,
		.prop_values_ptr = (u64)(u64l)a_vals,
		.user_data = 0xA1B,
	};
	long r = ioc(fd, DRM_IOCTL_MODE_ATOMIC, &at);
	n_objs = n_props = 0;
	return r;
}

// "type"'s values (its enum: "Overlay" 0, "Primary" 1, "Cursor" 2), which
// the uapi headers do not name.
#define PLANE_OVERLAY 0
#define PLANE_PRIMARY 1

// ---------------------------------------------------------------------------
// The album's script: one configuration of the two overlays a frame
// ---------------------------------------------------------------------------

#define ONE 0x10000ll // 1.0 in 16.16

// A picture on an overlay: `step` source pixels an output pixel (16.16),
// the source point (cx, cy) (16.16) at the middle of its CRTC rectangle,
// which is the screen moved `dx` pixels across.
struct view {
	int on;
	u32 alpha; // 0 to 255
	i64 step, cx, cy;
	int dx;
};

static i64 lerp(i64 a, i64 b, i64 k)
{
	return a + (b - a) * k / P;
}

static i64 min3(i64 a, i64 b, i64 c)
{
	i64 m = a < b ? a : b;
	return m < c ? m : c;
}

// The largest step at which a picture of pw x ph still covers the W x H
// screen, and at most 1:1.
static i64 fit(u32 pw, u32 ph, u32 W, u32 H)
{
	return min3(ONE, ((i64)pw << 16) / W, ((i64)ph << 16) / H);
}

static i64 frac(u32 n, i64 num, i64 den)
{
	return ((i64)n << 16) * num / den;
}

static struct view view(u32 alpha, i64 step, i64 cx, i64 cy, int dx)
{
	struct view v = { 1, alpha, step, cx, cy, dx };
	return v;
}

// Frame f's views of A (the lower overlay) and B (the upper), f from 0 to
// 5P. tests/rv64_soc_linux_gpu.rs (`album_views`) has the same.
static void frame_views(u32 f, u32 W, u32 H, const struct photo *a, const struct photo *b,
			struct view *va, struct view *vb)
{
	i64 sa = fit(a->pw, a->ph, W, H), sb = fit(b->pw, b->ph, W, H);
	i64 za = sa / 2, zb = sb / 2;
	i64 ax0 = frac(a->pw, 1, 2), ay0 = frac(a->ph, 1, 2);
	i64 ax1 = frac(a->pw, 5, 8), ay1 = frac(a->ph, 3, 8);
	i64 ax2 = frac(a->pw, 3, 8), ay2 = frac(a->ph, 5, 8);
	i64 bx0 = frac(b->pw, 1, 2), by0 = frac(b->ph, 3, 8);
	// B's last view has its right edge on the picture's: the scroll moves
	// that edge across the screen.
	i64 bx1 = ((i64)b->pw << 16) - (i64)W * sb / 2, by1 = frac(b->ph, 5, 8);
	struct view off = { 0, 0, ONE, 0, 0, 0 };
	*va = off;
	*vb = off;
	if (f == 0) {
		*va = view(255, sa, ax0, ay0, 0);
		return;
	}
	u32 phase = (f - 1) / P;
	i64 k = (f - 1) % P + 1;
	switch (phase) {
	case 0:
		*va = view(255, lerp(sa, za, k), lerp(ax0, ax1, k), lerp(ay0, ay1, k), 0);
		break;
	case 1:
		*va = view(255, za, lerp(ax1, ax2, k), lerp(ay1, ay2, k), 0);
		break;
	case 2:
		*va = view(255, za, ax2, ay2, 0);
		*vb = view((u32)lerp(0, 255, k), zb, bx0, by0, 0);
		break;
	case 3:
		*vb = view(255, lerp(zb, sb, k), lerp(bx0, bx1, k), lerp(by0, by1, k), 0);
		break;
	default:
		// A's left edge is the picture's (column 0, on a doubleword) as
		// it comes in; B's right edge the picture's as it leaves.
		*va = view(255, sa, (i64)W * sa / 2, ay0, (int)(W - W * k / P));
		if (k < P)
			*vb = view(255, sb, bx1, by1, -(int)(W * k / P));
		break;
	}
}

// Sets plane `p` to show view `v` of `pic` (or off), clamping the source
// rectangle into the picture.
static void show(const struct plane *p, u32 crtc, const struct view *v,
		 const struct buffer *pic, u32 W, u32 H)
{
	if (!v->on) {
		aset(p->id, p->prop[FB_ID], 0);
		aset(p->id, p->prop[CRTC_ID], 0);
		return;
	}
	i64 sw = (i64)W * v->step, sh = (i64)H * v->step;
	i64 sx = v->cx - sw / 2, sy = v->cy - sh / 2;
	i64 mx = ((i64)pic->w << 16) - sw, my = ((i64)pic->h << 16) - sh;
	if (mx < 0 || my < 0)
		fail("a view larger than its picture", v->step);
	sx = sx < 0 ? 0 : sx > mx ? mx : sx;
	sy = sy < 0 ? 0 : sy > my ? my : sy;
	aset(p->id, p->prop[FB_ID], pic->fb);
	aset(p->id, p->prop[CRTC_ID], crtc);
	aset(p->id, p->prop[SRC_X], (u64)sx);
	aset(p->id, p->prop[SRC_Y], (u64)sy);
	aset(p->id, p->prop[SRC_W], (u64)sw);
	aset(p->id, p->prop[SRC_H], (u64)sh);
	aset(p->id, p->prop[CRTC_X], (u64)(i64)v->dx);
	aset(p->id, p->prop[CRTC_Y], 0);
	aset(p->id, p->prop[CRTC_W], W);
	aset(p->id, p->prop[CRTC_H], H);
	aset(p->id, p->prop[ALPHA], (u64)v->alpha * 0x101);
}

// ---------------------------------------------------------------------------

void _start(void)
{
	long fd = sys6(SYS_openat, AT_FDCWD, (long)"/dev/dri/card0", O_RDWR, 0, 0, 0);
	must(fd, "open /dev/dri/card0");
	char name[16];
	struct drm_version ver = { .name_len = sizeof name - 1, .name = name };
	must(ioc((int)fd, DRM_IOCTL_VERSION, &ver), "VERSION");
	name[ver.name_len < sizeof name ? ver.name_len : sizeof name - 1] = 0;
	if (!same(name, "gpu2d"))
		fail("card0 is not gpu2d", 0);
	u32 version = (u32)param((int)fd, GPU2D_PARAM_VERSION);
	u32 decoders = (u32)param((int)fd, GPU2D_PARAM_DECODERS);
	u32 layout = (u32)param((int)fd, GPU2D_PARAM_LAYOUT_JPEG);
	u32 LW = (layout & 0x7F) * 32, LH = (layout >> 8 & 0x7F) * 32;
	if (!(decoders & 1) || !LW || !LH)
		fail("JPEG is not set up", decoders);
	put("album: card0 is gpu2d ");
	putu((u64)ver.version_major);
	put(".");
	putu((u64)ver.version_minor);
	put(", GPU version ");
	putu(version);
	put(", decoders set up ");
	puth(decoders);
	put(", JPEG's slots hold ");
	putu(LW);
	put("x");
	putu(LH);
	end();

	struct drm_set_client_cap cap = { .capability = DRM_CLIENT_CAP_ATOMIC, .value = 1 };
	must(ioc((int)fd, DRM_IOCTL_SET_CLIENT_CAP, &cap), "SET_CLIENT_CAP ATOMIC");
	u32 crtcs[4], conns[4];
	struct drm_mode_card_res res = {
		.crtc_id_ptr = (u64)(u64l)crtcs,
		.connector_id_ptr = (u64)(u64l)conns,
		.count_crtcs = 4,
		.count_connectors = 4,
	};
	must(ioc((int)fd, DRM_IOCTL_MODE_GETRESOURCES, &res), "GETRESOURCES");
	if (res.count_crtcs != 1 || res.count_connectors != 1)
		fail("CRTCs and connectors not one each", res.count_crtcs * 10 + res.count_connectors);
	struct drm_mode_modeinfo modes[4];
	struct drm_mode_get_connector gc = {
		.connector_id = conns[0],
		.modes_ptr = (u64)(u64l)modes,
		.count_modes = 4,
	};
	must(ioc((int)fd, DRM_IOCTL_MODE_GETCONNECTOR, &gc), "GETCONNECTOR");
	if (gc.count_modes != 1)
		fail("modes", gc.count_modes);
	u32 W = modes[0].hdisplay, H = modes[0].vdisplay;
	u32 crtc = crtcs[0];

	u32 ids[8];
	struct drm_mode_get_plane_res pr = {
		.plane_id_ptr = (u64)(u64l)ids,
		.count_planes = 8,
	};
	must(ioc((int)fd, DRM_IOCTL_MODE_GETPLANERESOURCES, &pr), "GETPLANERESOURCES");
	if (pr.count_planes != 3)
		fail("planes (want a primary and two overlays)", pr.count_planes);
	static struct plane all[3];
	struct plane *primary = 0, *ov[2] = { 0, 0 };
	for (int i = 0; i < 3; i++) {
		plane_props((int)fd, ids[i], &all[i]);
		if (all[i].val[TYPE] == PLANE_PRIMARY)
			primary = &all[i];
		else if (all[i].val[TYPE] == PLANE_OVERLAY && all[i].val[ZPOS] >= 1 &&
			 all[i].val[ZPOS] <= 2 && all[i].prop[ALPHA])
			ov[all[i].val[ZPOS] - 1] = &all[i];
	}
	if (!primary || !ov[0] || !ov[1])
		fail("the planes are not a primary and two overlays with alpha at zpos 1 and 2", 0);
	put("album: mode ");
	putu(W);
	put("x");
	putu(H);
	put(", crtc ");
	putu(crtc);
	put(", planes ");
	putu(primary->id);
	put(" (primary), ");
	putu(ov[0]->id);
	put(" and ");
	putu(ov[1]->id);
	put(" (overlays)");
	end();

	// The photographs, one at a time (steps 2 to 4 above).
	static struct photo ph[PHOTOS];
	static const char *const path[PHOTOS] = { "/album/0.jpg", "/album/1.jpg" };
	for (int k = 0; k < PHOTOS; k++) {
		struct photo *p = &ph[k];
		p->bytes = read_file(path[k]);
		jpeg_size(file, p->bytes, &p->w, &p->h);
		p->scale = choose_scale(p->w, p->h, W, H, LW, LH);
		p->pw = scaled(p->w, p->scale);
		p->ph = scaled(p->h, p->scale);
		make_buffer((int)fd, p->pw, p->ph, 1, &p->pic);
		// 1 KiB rows of RGB565, as many as the stream needs.
		make_buffer((int)fd, 512, (p->bytes + 1023) / 1024, 0, &p->stream);
		for (u32 i = 0; i < p->bytes; i++)
			p->stream.map[i] = file[i];
		put("album: photo ");
		putu((u64)k);
		put(" ");
		putu(p->w);
		put("x");
		putu(p->h);
		put(", ");
		putu(p->bytes);
		put(" bytes, at 1/");
		putu(1u << p->scale);
		put(": ");
		putu(p->pw);
		put("x");
		putu(p->ph);
		put(", stream at ");
		puth(p->stream.address);
		put(", picture at ");
		puth(p->pic.address);
		put(" pitch ");
		putu(p->pic.pitch);
		end();

		if (k == 0) {
			int refused = refusals((int)fd, p, decoders);
			put("album: ");
			putu((u64)refused);
			put(" bad decoder submissions refused");
			end();
		}
		// A stream the decoder refuses: photo 0 whole, when the slots
		// cannot hold it. The GPU halts on the DEC_WAIT (error 5); WAIT
		// says EIO and the driver resets the GPU, decoders and all.
		if (k == 0 && (p->w > LW || p->h > LH)) {
			u32 fence;
			decode_commands(p, 0, p->pw, p->ph);
			must(submit((int)fd, &fence), "SUBMIT (photo 0 at 1/1)");
			long r = wait_fence((int)fd, fence);
			if (r != -EIO)
				fail("photo 0 at 1/1, more than the slots hold, did not end in EIO", r);
			put("album: photo 0 at 1/1 is ");
			putu(p->w);
			put("x");
			putu(p->h);
			put(", more than the slots hold: fence ");
			putu(fence);
			put(" lost to the decoder's refusal (EIO)");
			end();
		}

		u32 fence;
		u64 t = now_ns();
		decode_commands(p, p->scale, p->pw, p->ph);
		must(submit((int)fd, &fence), "SUBMIT (a photograph)");
		must(wait_fence((int)fd, fence), "WAIT (a photograph)");
		t = now_ns() - t;
		free_buffer((int)fd, &p->stream);
		put("album: photo ");
		putu((u64)k);
		put(" decoded and blitted, fence ");
		putu(fence);
		put(", in ");
		putu(t);
		put(" ns");
		end();
	}

	// The album: a configuration a frame.
	u32 configs = 1 + 5 * P;
	put("album: ");
	putu(P);
	put(" frames a phase, ");
	putu(configs);
	put(" configurations");
	end();
	static u32 seq[1 + 5 * P];
	u64 t_lo = ~0ull, t_hi = 0, t_sum = 0, c_lo = ~0ull, c_hi = 0, c_sum = 0;
	u64 t0 = now_ns();
	for (u32 f = 0; f < configs; f++) {
		struct view va, vb;
		frame_views(f, W, H, &ph[0], &ph[1], &va, &vb);
		if (f == 0) {
			aset(primary->id, primary->prop[FB_ID], 0);
			aset(primary->id, primary->prop[CRTC_ID], 0);
		}
		show(ov[0], crtc, &va, &ph[0].pic, W, H);
		show(ov[1], crtc, &vb, &ph[1].pic, W, H);
		u64 t = now_ns();
		must(acommit((int)fd, DRM_MODE_PAGE_FLIP_EVENT), "ATOMIC");
		u64 c = now_ns() - t;
		struct drm_event_vblank ev;
		long got = sys3(SYS_read, fd, (long)&ev, sizeof ev);
		if (got != (long)sizeof ev || ev.base.type != DRM_EVENT_FLIP_COMPLETE ||
		    ev.user_data != 0xA1B)
			fail("a commit's event", got);
		t = now_ns() - t;
		seq[f] = ev.sequence;
		if (t < t_lo)
			t_lo = t;
		if (t > t_hi)
			t_hi = t;
		t_sum += t;
		if (c < c_lo)
			c_lo = c;
		if (c > c_hi)
			c_hi = c;
		c_sum += c;
	}
	u64 total = now_ns() - t0;
	put("album: ");
	putu(configs);
	put(" commits in ");
	putu(total);
	put(" ns; a commit to its event ");
	putu(t_lo);
	put(" to ");
	putu(t_hi);
	put(" ns, mean ");
	putu(t_sum / configs);
	put("; the ioctl ");
	putu(c_lo);
	put(" to ");
	putu(c_hi);
	put(", mean ");
	putu(c_sum / configs);
	end();
	put("album: event sequences");
	for (u32 f = 0; f < configs; f++) {
		put(" ");
		putu(seq[f]);
	}
	end();
	put("album: done");
	end();
	sleep_forever();
}
