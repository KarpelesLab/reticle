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
//   7. shows A (SETCRTC), then flips to B with an event, reads the event;
//   8. prints `gpu2d-test: done` and sleeps forever, holding the device,
//      so that B stays on the screen.
//
// Every step prints a line to the console (the 16550); a failure prints
// `gpu2d-test: error ...` and stops there. The test renders A and B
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
#define SYS_mmap 222

#define AT_FDCWD -100
#define O_RDWR 2
#define O_WRONLY 1
#define O_NOCTTY 0400
#define PROT_RW 3
#define MAP_SHARED 1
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
	put("gpu2d-test: done");
	end();
	sleep_forever();
}
