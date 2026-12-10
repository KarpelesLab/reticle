// gpu2d_test.c -- /init of the kernel with the gpu2d driver
// (tools/rv64_soc_build.sh linux-gpu2d), which tests/rv64_soc_linux_gpu.rs
// boots. User space, MIT like the rest of the repository; it includes
// gpu2d_drm.h, which is dual-licensed for that.
//
// A static RV64 Linux program with no C library, built against the
// kernel's own installed uapi headers. It:
//
//   1. writes a line to /dev/tty1, the framebuffer console, and waits
//      a little so that the display shows it;
//   2. opens /dev/dri/card0, checks the driver's name, finds the CRTC,
//      the connector and its one mode;
//   3. makes two dumb buffers A and B the mode's size and framebuffers
//      of them, and asks the driver where the GPU sees them;
//   4. draws through the GPU's ring, in one submission, then waits on
//      its fence:
//        A: FILL the screen, FILL a rectangle, COPY it to the opposite
//           corner, FILL a bar across;
//        B: COPY A whole, FILL a rectangle in the middle, FILL one partly
//           off the top left (clipped by the GPU);
//   5. maps B and writes a diagonal into it with the CPU;
//   6. checks that two submissions are refused: a surface outside the
//      display region, and a FENCE (the driver's own);
//   7. halts the engine on purpose: a SCALE whose source rectangle is
//      off its surface (the driver lets it through; the GPU refuses it,
//      error 3), with a FILL of all B after it that must be dropped.
//      WAIT on it must say EIO; the fence before it must still read as
//      reached; a FILL into B submitted after the driver's reset must run;
//  7a. hangs the engine through the decoder (hang() below), which only the
//      driver's watchdog can find: WAIT must say EIO, and a decode after
//      the reset must run. The kernel this runs on is given a 100 ms
//      watchdog (gpu2d_drv.hang_ms) instead of the 2 s default;
//   8. shows A (SETCRTC), then flips to B with an event, reads the event;
//   9. finds the planes and, through atomic commits with events, shows C
//      and D, two configurations of the overlays (planes() below), and
//      checks that two it cannot show are refused;
//  10. prints `gpu2d-test: done` and sleeps forever, holding the device,
//      so that D stays on the screen.
//
// Every step prints a line to the console (the 16550); a failure prints
// `gpu2d-test: error ...` and stops there. The test renders A, B, C and D
// again from this script, with the GPU's reference renderer, and holds
// the pixel stream to them.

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
#define SYS_mmap 222
#define O_RDONLY 0
#define CLOCK_MONOTONIC 1

#define AT_FDCWD -100
#define O_RDWR 2
#define O_WRONLY 1
#define O_NOCTTY 0400
#define PROT_RW 3
#define MAP_SHARED 1
#define EIO 5
#define EINVAL 22

typedef unsigned long u64l;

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

static char line[160];
static int len;

static void put(const char *s)
{
	while (*s && len < (int)sizeof line - 1)
		line[len++] = *s++;
}

static void putu(u64l v)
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

static void puth(u64l v)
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
	put("gpu2d-test: error ");
	put(what);
	put(": ");
	if (ret < 0) {
		put("errno ");
		putu((u64l)-ret);
	} else {
		putu((u64l)ret);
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

// ---------------------------------------------------------------------------
// Commands (ip/video/gpu2d/README.md, "Commands")
// ---------------------------------------------------------------------------

static unsigned long long cmds[64];
static int ncmd;

static unsigned long long rect(int x, int y, int w, int h)
{
	return (unsigned long long)(x & 0xFFFF) | (unsigned long long)(y & 0xFFFF) << 16 |
	       (unsigned long long)(w & 0xFFFF) << 32 | (unsigned long long)(h & 0xFFFF) << 48;
}

static void surface(int op, unsigned long long base, int stride, int w, int h)
{
	cmds[ncmd++] = op | (base & 0xFFFFFFFFull) << 32;
	cmds[ncmd++] = (unsigned long long)stride | (unsigned long long)w << 16 |
		       (unsigned long long)h << 32;
}

static void fill(int x, int y, int w, int h, unsigned colour)
{
	cmds[ncmd++] = 0x03 | (unsigned long long)colour << 16;
	cmds[ncmd++] = rect(x, y, w, h);
}

static void copy(int x, int y, int w, int h, int sx, int sy)
{
	cmds[ncmd++] = 0x04;
	cmds[ncmd++] = rect(x, y, w, h);
	cmds[ncmd++] = (unsigned long long)(sx & 0xFFFF) | (unsigned long long)(sy & 0xFFFF) << 16;
}

static long submit(int fd, unsigned *fence)
{
	struct drm_gpu2d_submit s = {
		.commands = (unsigned long long)(u64l)cmds,
		.size = (unsigned)ncmd * 8,
	};
	long ret = ioc(fd, DRM_IOCTL_GPU2D_SUBMIT, &s);
	ncmd = 0;
	if (fence)
		*fence = s.fence;
	return ret;
}

// ---------------------------------------------------------------------------

// The colours, which tests/rv64_soc_linux_gpu.rs repeats.
#define C_BACK 0x2945
#define C_RECT 0xF800
#define C_BAR 0x07E0
#define C_MID 0x001F
#define C_CORNER 0xFFE0
#define C_DIAG 0xFFFF
#define C_LOST 0xF81F
#define C_AFTER 0x07FF

struct buffer {
	unsigned handle, fb, pitch;
	unsigned long long size, address;
};

static void make_buffer(int fd, int w, int h, struct buffer *b)
{
	struct drm_mode_create_dumb c = { .width = (unsigned)w, .height = (unsigned)h, .bpp = 16 };
	must(ioc(fd, DRM_IOCTL_MODE_CREATE_DUMB, &c), "CREATE_DUMB");
	b->handle = c.handle;
	b->pitch = c.pitch;
	b->size = c.size;
	struct drm_mode_fb_cmd2 f = {
		.width = (unsigned)w,
		.height = (unsigned)h,
		.pixel_format = DRM_FORMAT_RGB565,
	};
	f.handles[0] = c.handle;
	f.pitches[0] = c.pitch;
	must(ioc(fd, DRM_IOCTL_MODE_ADDFB2, &f), "ADDFB2");
	b->fb = f.fb_id;
	struct drm_gpu2d_gem_info g = { .handle = c.handle };
	must(ioc(fd, DRM_IOCTL_GPU2D_GEM_INFO, &g), "GPU2D_GEM_INFO");
	b->address = g.address;
}

// ---------------------------------------------------------------------------
// Planes, through atomic commits
// ---------------------------------------------------------------------------

static int same(const char *x, const char *y)
{
	while (*x && *x == *y) {
		x++;
		y++;
	}
	return *x == *y;
}

// The id of object `obj`'s property `name`, and its value; 0 if it has none.
static unsigned prop(int fd, unsigned obj, unsigned type, const char *name,
		     unsigned long long *value)
{
	unsigned ids[48];
	unsigned long long vals[48];
	struct drm_mode_obj_get_properties gp = {
		.props_ptr = (unsigned long long)(u64l)ids,
		.prop_values_ptr = (unsigned long long)(u64l)vals,
		.count_props = 48,
		.obj_id = obj,
		.obj_type = type,
	};
	must(ioc(fd, DRM_IOCTL_MODE_OBJ_GETPROPERTIES, &gp), "OBJ_GETPROPERTIES");
	for (unsigned i = 0; i < gp.count_props && i < 48; i++) {
		struct drm_mode_get_property p = { .prop_id = ids[i] };
		must(ioc(fd, DRM_IOCTL_MODE_GETPROPERTY, &p), "GETPROPERTY");
		if (same(p.name, name)) {
			if (value)
				*value = vals[i];
			return ids[i];
		}
	}
	return 0;
}

struct plane {
	unsigned id, fb, crtc, sx, sy, sw, sh, cx, cy, cw, ch, alpha, filter;
	unsigned long long type, zpos;
};

static void plane_props(int fd, unsigned id, struct plane *p)
{
	const unsigned t = DRM_MODE_OBJECT_PLANE;
	p->id = id;
	p->fb = prop(fd, id, t, "FB_ID", 0);
	p->crtc = prop(fd, id, t, "CRTC_ID", 0);
	p->sx = prop(fd, id, t, "SRC_X", 0);
	p->sy = prop(fd, id, t, "SRC_Y", 0);
	p->sw = prop(fd, id, t, "SRC_W", 0);
	p->sh = prop(fd, id, t, "SRC_H", 0);
	p->cx = prop(fd, id, t, "CRTC_X", 0);
	p->cy = prop(fd, id, t, "CRTC_Y", 0);
	p->cw = prop(fd, id, t, "CRTC_W", 0);
	p->ch = prop(fd, id, t, "CRTC_H", 0);
	p->alpha = prop(fd, id, t, "alpha", 0);
	p->filter = prop(fd, id, t, "SCALING_FILTER", 0);
	if (!prop(fd, id, t, "type", &p->type))
		fail("a plane without a type", id);
	if (!prop(fd, id, t, "zpos", &p->zpos))
		fail("a plane without a zpos", id);
	if (!p->fb || !p->crtc || !p->sx || !p->sy || !p->sw || !p->sh || !p->cx ||
	    !p->cy || !p->cw || !p->ch)
		fail("a plane without the standard properties", id);
}

static unsigned a_objs[4], a_counts[4], a_props[48];
static unsigned long long a_vals[48];
static unsigned n_objs, n_props;

static void aset(unsigned obj, unsigned prop_id, unsigned long long v)
{
	if (!n_objs || a_objs[n_objs - 1] != obj) {
		a_objs[n_objs] = obj;
		a_counts[n_objs++] = 0;
	}
	a_counts[n_objs - 1]++;
	a_props[n_props] = prop_id;
	a_vals[n_props++] = v;
}

// src in 16.16, crtc in pixels; alpha 16 bits; filter 0 default
// (bilinear), 1 nearest.
static void show(const struct plane *p, unsigned crtc, unsigned fb, unsigned sx, unsigned sy,
		 unsigned sw, unsigned sh, int cx, int cy, unsigned cw, unsigned ch,
		 unsigned alpha, unsigned filter)
{
	aset(p->id, p->fb, fb);
	aset(p->id, p->crtc, crtc);
	aset(p->id, p->sx, sx);
	aset(p->id, p->sy, sy);
	aset(p->id, p->sw, sw);
	aset(p->id, p->sh, sh);
	aset(p->id, p->cx, (unsigned long long)(long long)cx);
	aset(p->id, p->cy, (unsigned long long)(long long)cy);
	aset(p->id, p->cw, cw);
	aset(p->id, p->ch, ch);
	if (p->alpha)
		aset(p->id, p->alpha, alpha);
	if (p->filter)
		aset(p->id, p->filter, filter);
}

static void hide(const struct plane *p)
{
	aset(p->id, p->fb, 0);
	aset(p->id, p->crtc, 0);
}

static long acommit(int fd, unsigned flags)
{
	struct drm_mode_atomic at = {
		.flags = flags,
		.count_objs = n_objs,
		.objs_ptr = (unsigned long long)(u64l)a_objs,
		.count_props_ptr = (unsigned long long)(u64l)a_counts,
		.props_ptr = (unsigned long long)(u64l)a_props,
		.prop_values_ptr = (unsigned long long)(u64l)a_vals,
		.user_data = 0xC,
	};
	long r = ioc(fd, DRM_IOCTL_MODE_ATOMIC, &at);
	n_objs = n_props = 0;
	return r;
}

// A commit with an event, and the event read back.
static unsigned acommit_and_wait(int fd, const char *what)
{
	must(acommit(fd, DRM_MODE_PAGE_FLIP_EVENT), what);
	struct drm_event_vblank ev;
	long got = sys3(SYS_read, fd, (long)&ev, sizeof ev);
	if (got != (long)sizeof ev || ev.base.type != DRM_EVENT_FLIP_COMPLETE || ev.user_data != 0xC)
		fail("an atomic commit's event", got);
	return ev.sequence;
}

// The "type" property's values (its enum: "Overlay" 0, "Primary" 1, "Cursor"
// 2), which the uapi headers do not name.
#define PLANE_OVERLAY 0
#define PLANE_PRIMARY 1

// 16.16 of a number of quarter pixels.
#define FX4(q) ((unsigned)(q) << 14)

// With B on the primary plane, the overlays (tests/rv64_soc_linux_gpu.rs
// renders C and D from the same numbers):
//   C: A's top-left quarter, 32 x 24, scaled 1.5x to 48 x 36 at (10, 6),
//      bilinear, alpha 0xC0, over B on the primary;
//   refused (TEST_ONLY): a third plane visible, and a window whose left
//      edge is on the screen but not on a doubleword of its surface;
//   D: the primary off; B on the lower overlay, alpha 0x80, over the
//      black background; A from (2.5, 1.25), 32.5 x 24, on the upper one
//      at (-6, 20), 48 x 36 (partly off the left and the bottom), nearest,
//      opaque.
static void planes(int fd, unsigned crtc, const struct buffer *a, const struct buffer *b)
{
	struct drm_set_client_cap cap = { .capability = DRM_CLIENT_CAP_ATOMIC, .value = 1 };
	must(ioc(fd, DRM_IOCTL_SET_CLIENT_CAP, &cap), "SET_CLIENT_CAP ATOMIC");
	unsigned ids[8];
	struct drm_mode_get_plane_res pr = {
		.plane_id_ptr = (unsigned long long)(u64l)ids,
		.count_planes = 8,
	};
	must(ioc(fd, DRM_IOCTL_MODE_GETPLANERESOURCES, &pr), "GETPLANERESOURCES");
	if (pr.count_planes != 3)
		fail("planes (want a primary and two overlays)", pr.count_planes);
	struct plane all[3], *primary = 0, *ov[2] = { 0, 0 };
	for (int i = 0; i < 3; i++) {
		plane_props(fd, ids[i], &all[i]);
		if (all[i].type == PLANE_PRIMARY)
			primary = &all[i];
		else if (all[i].type == PLANE_OVERLAY && all[i].zpos >= 1 &&
			 all[i].zpos <= 2)
			ov[all[i].zpos - 1] = &all[i];
	}
	if (!primary || !ov[0] || !ov[1] || primary->zpos != 0 || !ov[0]->alpha ||
	    !ov[0]->filter || !ov[1]->alpha || !ov[1]->filter)
		fail("the planes are not a primary at zpos 0 and overlays at 1 and 2 with "
		     "alpha and SCALING_FILTER", 0);
	put("gpu2d-test: planes ");
	putu(primary->id);
	put(" (primary), ");
	putu(ov[0]->id);
	put(" and ");
	putu(ov[1]->id);
	put(" (overlays, zpos 1 and 2)");
	end();

	show(ov[0], crtc, a->fb, 0, 0, FX4(128), FX4(96), 10, 6, 48, 36, 0xC0C0, 0);
	unsigned seq = acommit_and_wait(fd, "ATOMIC (C)");
	put("gpu2d-test: showing C, event sequence ");
	putu(seq);
	end();

	show(ov[1], crtc, a->fb, 0, 0, FX4(64), FX4(64), 0, 0, 16, 16, 0xFFFF, 0);
	long r = acommit(fd, DRM_MODE_ATOMIC_TEST_ONLY);
	if (r != -EINVAL)
		fail("three planes visible were not refused", r);
	show(ov[0], crtc, a->fb, FX4(4), 0, FX4(128), FX4(96), 10, 6, 48, 36, 0xC0C0, 0);
	r = acommit(fd, DRM_MODE_ATOMIC_TEST_ONLY);
	if (r != -EINVAL)
		fail("a window off its doubleword on the screen was not refused", r);
	put("gpu2d-test: three planes and an unaligned window refused");
	end();

	hide(primary);
	show(ov[0], crtc, b->fb, 0, 0, FX4(256), FX4(192), 0, 0, 64, 48, 0x8080, 0);
	show(ov[1], crtc, a->fb, FX4(10), FX4(5), FX4(130), FX4(96), -6, 20, 48, 36, 0xFFFF, 1);
	seq = acommit_and_wait(fd, "ATOMIC (D)");
	put("gpu2d-test: showing D, event sequence ");
	putu(seq);
	end();
}

// ---------------------------------------------------------------------------
// A hang, and the driver's watchdog
// ---------------------------------------------------------------------------

#define OP_DEC_START 0x10
#define OP_DEC_WAIT 0x11
#define OP_DEC_RELEASE 0x13
#define DEC_JPEG 0
#define DEC_LAST (1ull << 12)
// Pictures in the stream that hangs: more than the one its submission
// takes plus the simulation's three JPEG slots, with a whole picture's
// bytes to spare.
#define HANG_COPIES 8

static unsigned char jpeg[2048];

static u64l now_ms(void)
{
	struct {
		long sec, nsec;
	} t;
	must(sys3(SYS_clock_gettime, CLOCK_MONOTONIC, (long)&t, 0), "clock_gettime");
	return (u64l)t.sec * 1000 + (u64l)t.nsec / 1000000;
}

// One submission decoding the JPEG stream at `at`, `bytes` long, and
// taking one picture: DEC_START, DEC_WAIT, DEC_RELEASE, the shape the
// driver's rules allow.
static long decode_one(int fd, unsigned long long at, unsigned bytes, unsigned *fence)
{
	cmds[ncmd++] = OP_DEC_START | (unsigned long long)DEC_JPEG << 8 | DEC_LAST |
		       (at & 0xFFFFFFFFull) << 32;
	cmds[ncmd++] = bytes;
	cmds[ncmd++] = OP_DEC_WAIT | (unsigned long long)DEC_JPEG << 8;
	cmds[ncmd++] = OP_DEC_RELEASE | (unsigned long long)DEC_JPEG << 8;
	return submit(fd, fence);
}

// A hang that the driver's rules allow (README.md, "What a submission may
// do": "its slots full of pictures the stream's own submission never
// took"). One submission starts a Motion JPEG stream of HANG_COPIES
// pictures and takes only the first; the decoder fills its three slots
// with the next three and stops taking the stream. The next submission's
// DEC_START waits for the decoder to take the rest of that stream first
// (ip/video/gpu2d/README.md, "The commands"), which it never does: the
// ring stops. The watchdog must find it, WAIT say EIO, and after its
// reset a decode must run again.
static void hang(int fd, int w)
{
	long f = sys6(SYS_openat, AT_FDCWD, (long)"/hang.jpg", O_RDONLY, 0, 0, 0);
	must(f, "open /hang.jpg");
	long n = sys3(SYS_read, f, (long)jpeg, sizeof jpeg);
	if (n <= 0 || n == (long)sizeof jpeg)
		fail("read /hang.jpg", n);
	sys3(SYS_close, f, 0, 0);
	unsigned bytes = (unsigned)n, total = HANG_COPIES * bytes;
	int rows = (int)((total + 2 * (unsigned)w - 1) / (2 * (unsigned)w));
	struct buffer s;
	make_buffer(fd, w, rows, &s);
	struct drm_mode_map_dumb md = { .handle = s.handle };
	must(ioc(fd, DRM_IOCTL_MODE_MAP_DUMB, &md), "MAP_DUMB (the stream)");
	long map = sys6(SYS_mmap, 0, (long)s.size, PROT_RW, MAP_SHARED, fd, (long)md.offset);
	if (map < 0 && map > -4096)
		fail("mmap (the stream)", map);
	for (int k = 0; k < HANG_COPIES; k++)
		memcpy((void *)(map + (long)k * bytes), jpeg, bytes);

	unsigned first, stuck, again;
	must(decode_one(fd, s.address, total, &first), "SUBMIT (the stream left in the decoder)");
	struct drm_gpu2d_wait wt = { .fence = first, .timeout_ns = 2000000000 };
	must(ioc(fd, DRM_IOCTL_GPU2D_WAIT, &wt), "WAIT (the stream left in the decoder)");
	must(decode_one(fd, s.address, bytes, &stuck), "SUBMIT (the one that hangs)");
	u64l t0 = now_ms();
	wt = (struct drm_gpu2d_wait){ .fence = stuck, .timeout_ns = 20000000000ll };
	long r = ioc(fd, DRM_IOCTL_GPU2D_WAIT, &wt);
	u64l t1 = now_ms();
	if (r != -EIO)
		fail("WAIT on the hung submission did not say EIO", r);
	must(decode_one(fd, s.address, bytes, &again), "SUBMIT (after the hang)");
	wt = (struct drm_gpu2d_wait){ .fence = again, .timeout_ns = 2000000000 };
	must(ioc(fd, DRM_IOCTL_GPU2D_WAIT, &wt), "WAIT (after the hang)");
	put("gpu2d-test: fence ");
	putu(first);
	put(" left ");
	putu(HANG_COPIES - 1);
	put(" pictures in the decoder, fence ");
	putu(stuck);
	put(" hung (EIO after ");
	putu(t1 - t0);
	put(" ms), fence ");
	putu(again);
	put(" decoded after the reset");
	end();
}

void _start(void)
{
	static const char hello[] = "gpu2d console\n";
	long tty = sys6(SYS_openat, AT_FDCWD, (long)"/dev/tty1", O_WRONLY | O_NOCTTY, 0, 0, 0);
	must(tty, "open /dev/tty1");
	must(sys3(SYS_write, tty, (long)hello, sizeof hello - 1), "write /dev/tty1");
	struct {
		long sec, nsec;
	} pause = { 0, 30000000 };
	sys6(SYS_ppoll, 0, 0, (long)&pause, 0, 0, 0);
	put("gpu2d-test: wrote to tty1");
	end();

	long fd = sys6(SYS_openat, AT_FDCWD, (long)"/dev/dri/card0", O_RDWR, 0, 0, 0);
	must(fd, "open /dev/dri/card0");
	char name[16];
	struct drm_version v = { .name_len = sizeof name - 1, .name = name };
	must(ioc((int)fd, DRM_IOCTL_VERSION, &v), "VERSION");
	name[v.name_len < sizeof name ? v.name_len : sizeof name - 1] = 0;
	put("gpu2d-test: card0 is ");
	put(name);
	put(" ");
	putu((u64l)v.version_major);
	put(".");
	putu((u64l)v.version_minor);
	end();

	unsigned crtcs[4], conns[4];
	struct drm_mode_card_res res = {
		.crtc_id_ptr = (unsigned long long)(u64l)crtcs,
		.connector_id_ptr = (unsigned long long)(u64l)conns,
		.count_crtcs = 4,
		.count_connectors = 4,
	};
	must(ioc((int)fd, DRM_IOCTL_MODE_GETRESOURCES, &res), "GETRESOURCES");
	if (res.count_crtcs != 1 || res.count_connectors != 1)
		fail("CRTCs and connectors not one each", res.count_crtcs * 10 + res.count_connectors);
	struct drm_mode_modeinfo modes[4];
	struct drm_mode_get_connector gc = { .connector_id = conns[0] };
	must(ioc((int)fd, DRM_IOCTL_MODE_GETCONNECTOR, &gc), "GETCONNECTOR (probe)");
	if (gc.count_modes != 1)
		fail("modes", gc.count_modes);
	gc = (struct drm_mode_get_connector){
		.connector_id = conns[0],
		.modes_ptr = (unsigned long long)(u64l)modes,
		.count_modes = 4,
	};
	must(ioc((int)fd, DRM_IOCTL_MODE_GETCONNECTOR, &gc), "GETCONNECTOR");
	int w = modes[0].hdisplay, h = modes[0].vdisplay;
	put("gpu2d-test: mode ");
	putu((u64l)w);
	put("x");
	putu((u64l)h);
	put(", crtc ");
	putu(crtcs[0]);
	put(", connector ");
	putu(conns[0]);
	end();

	struct buffer a, b;
	make_buffer((int)fd, w, h, &a);
	make_buffer((int)fd, w, h, &b);
	put("gpu2d-test: buffers at ");
	puth(a.address);
	put(" and ");
	puth(b.address);
	put(", pitch ");
	putu(a.pitch);
	end();

	// A, then B from A.
	int rw = w / 4, rh = h / 4;
	surface(0x01, a.address, (int)a.pitch, w, h);
	fill(0, 0, w, h, C_BACK);
	fill(2, 2, rw, rh, C_RECT);
	surface(0x02, a.address, (int)a.pitch, w, h);
	copy(w - rw - 2, h - rh - 2, rw, rh, 2, 2);
	fill(0, h / 2, w, 2, C_BAR);
	surface(0x01, b.address, (int)b.pitch, w, h);
	copy(0, 0, w, h, 0, 0);
	fill(w / 4, h / 4, w / 2, h / 2, C_MID);
	fill(-4, -4, 10, 10, C_CORNER);
	unsigned fence;
	must(submit((int)fd, &fence), "SUBMIT");
	struct drm_gpu2d_wait wt = { .fence = fence, .timeout_ns = 2000000000 };
	must(ioc((int)fd, DRM_IOCTL_GPU2D_WAIT, &wt), "WAIT");
	put("gpu2d-test: fence ");
	putu(fence);
	put(" reached");
	end();

	// The CPU's diagonal into B, through the mapping.
	struct drm_mode_map_dumb md = { .handle = b.handle };
	must(ioc((int)fd, DRM_IOCTL_MODE_MAP_DUMB, &md), "MAP_DUMB");
	long map = sys6(SYS_mmap, 0, (long)b.size, PROT_RW, MAP_SHARED, fd, (long)md.offset);
	if (map < 0 && map > -4096)
		fail("mmap", map);
	for (int i = 0; i < w && i < h; i++)
		*(volatile unsigned short *)(map + (long)i * b.pitch + 2 * i) = C_DIAG;

	// Refused: a surface outside the display region, and a FENCE.
	surface(0x01, 0x80000000ull, (int)a.pitch, w, h);
	long r = submit((int)fd, 0);
	if (r != -EINVAL)
		fail("a surface outside the display region was not refused", r);
	cmds[ncmd++] = 0x08 | 7ull << 32;
	r = submit((int)fd, 0);
	if (r != -EINVAL)
		fail("a FENCE was not refused", r);
	put("gpu2d-test: bad submissions refused");
	end();

	// An engine error. SCALE's source rectangle is not checked by the
	// driver (the GPU checks it: README, "Errors", code 3), so this
	// submission is let through and halts the engine at the SCALE,
	// which writes nothing; the FILL after it is dropped with it. WAIT
	// then says EIO, the driver resets the engine, the fence before is
	// still reached, and the next submission runs.
	surface(0x02, a.address, (int)a.pitch, w, h);
	surface(0x01, b.address, (int)b.pitch, w, h);
	cmds[ncmd++] = 0x05;
	cmds[ncmd++] = rect(0, 0, 16, 16);
	cmds[ncmd++] = rect(w - 4, 0, 8, 8);
	fill(0, 0, w, h, C_LOST);
	unsigned bad;
	must(submit((int)fd, &bad), "SUBMIT (the halting one)");
	wt = (struct drm_gpu2d_wait){ .fence = bad, .timeout_ns = 2000000000 };
	r = ioc((int)fd, DRM_IOCTL_GPU2D_WAIT, &wt);
	if (r != -EIO)
		fail("WAIT on the halting submission did not say EIO", r);
	wt = (struct drm_gpu2d_wait){ .fence = fence, .timeout_ns = 0 };
	must(ioc((int)fd, DRM_IOCTL_GPU2D_WAIT, &wt), "WAIT on the fence before the error");
	surface(0x01, b.address, (int)b.pitch, w, h);
	fill(w - 12, 2, 8, 6, C_AFTER);
	unsigned after;
	must(submit((int)fd, &after), "SUBMIT (after the error)");
	wt = (struct drm_gpu2d_wait){ .fence = after, .timeout_ns = 2000000000 };
	must(ioc((int)fd, DRM_IOCTL_GPU2D_WAIT, &wt), "WAIT (after the error)");
	put("gpu2d-test: fence ");
	putu(bad);
	put(" lost to an engine error (EIO), fence ");
	putu(fence);
	put(" still reached, fence ");
	putu(after);
	put(" reached after the reset");
	end();

	hang((int)fd, w);

	struct drm_mode_crtc sc = {
		.set_connectors_ptr = (unsigned long long)(u64l)conns,
		.count_connectors = 1,
		.crtc_id = crtcs[0],
		.fb_id = a.fb,
		.mode_valid = 1,
		.mode = modes[0],
	};
	must(ioc((int)fd, DRM_IOCTL_MODE_SETCRTC, &sc), "SETCRTC");
	put("gpu2d-test: showing A");
	end();
	struct drm_mode_crtc_page_flip pf = {
		.crtc_id = crtcs[0],
		.fb_id = b.fb,
		.flags = DRM_MODE_PAGE_FLIP_EVENT,
		.user_data = 0xB,
	};
	must(ioc((int)fd, DRM_IOCTL_MODE_PAGE_FLIP, &pf), "PAGE_FLIP");
	struct drm_event_vblank ev;
	long got = sys3(SYS_read, fd, (long)&ev, sizeof ev);
	if (got != (long)sizeof ev || ev.base.type != DRM_EVENT_FLIP_COMPLETE || ev.user_data != 0xB)
		fail("the flip's event", got);
	put("gpu2d-test: flipped to B, event sequence ");
	putu(ev.sequence);
	end();

	planes((int)fd, crtcs[0], &a, &b);
	put("gpu2d-test: done");
	end();
	sleep_forever();
}
