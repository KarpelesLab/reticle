// SPDX-License-Identifier: GPL-2.0-only OR MIT
/*
 * gpu2d_drv.c -- a DRM driver for Reticle's 2D GPU, gpu2d
 * (ip/video/gpu2d in the Reticle repository), as examples/rv64_soc
 * builds it.
 *
 * This file is GPL-2.0-only because it is built into the Linux kernel;
 * the rest of the repository it lives in is MIT. README.md beside it
 * says what it supports and what was tested.
 *
 * The shape: one fixed mode at the size the GPU reports (SIZE), RGB565,
 * one CRTC with a primary plane and, when the GPU has display layers,
 * two overlay planes that scale and blend (*The display* below), with
 * the GEM DMA helpers. Every buffer object comes from the device tree's
 * "display" reserved region, all but its last page made the device's
 * coherent DMA pool, so scanout and drawing stay in it; that last page is
 * the command ring. A commit writes the pending scanout or
 * layer registers and COMMIT; its event is sent from the GPU's FLIP
 * interrupt, raised when the commit is taken at vertical blanking. VSYNC
 * is the vblank interrupt. fbdev emulation gives the console.
 *
 * User programs submit command buffers (gpu2d_drm.h): the driver checks
 * every command and address, copies them into the ring (also in the
 * display region) and follows them with a FENCE of its own; WAIT sleeps
 * on the FENCE interrupt. An ERROR interrupt halts the engine; the next
 * submitter or waiter resets it.
 */

#include <linux/devm-helpers.h>
#include <linux/dma-map-ops.h>
#include <linux/dma-mapping.h>
#include <linux/interrupt.h>
#include <linux/io.h>
#include <linux/iopoll.h>
#include <linux/module.h>
#include <linux/mutex.h>
#include <linux/of.h>
#include <linux/of_reserved_mem.h>
#include <linux/platform_device.h>
#include <linux/slab.h>
#include <linux/wait.h>
#include <linux/workqueue.h>

#include <drm/clients/drm_client_setup.h>
#include <drm/drm_atomic.h>
#include <drm/drm_atomic_helper.h>
#include <drm/drm_blend.h>
#include <drm/drm_connector.h>
#include <drm/drm_crtc.h>
#include <drm/drm_drv.h>
#include <drm/drm_encoder.h>
#include <drm/drm_dumb_buffers.h>
#include <drm/drm_fb_dma_helper.h>
#include <drm/drm_fbdev_dma.h>
#include <drm/drm_file.h>
#include <drm/drm_fourcc.h>
#include <drm/drm_framebuffer.h>
#include <drm/drm_gem.h>
#include <drm/drm_gem_dma_helper.h>
#include <drm/drm_gem_framebuffer_helper.h>
#include <drm/drm_ioctl.h>
#include <drm/drm_managed.h>
#include <drm/drm_modes.h>
#include <drm/drm_modeset_helper_vtables.h>
#include <drm/drm_plane.h>
#include <drm/drm_print.h>
#include <drm/drm_probe_helper.h>
#include <drm/drm_rect.h>
#include <drm/drm_simple_kms_helper.h>
#include <drm/drm_vblank.h>

#include "gpu2d_drm.h"

/* Registers (ip/video/gpu2d/README.md, "Registers"). */
#define GPU2D_REG_ID		0x00
#define GPU2D_REG_VERSION	0x04
#define GPU2D_REG_CTRL		0x08
#define GPU2D_REG_STATUS	0x0C
#define GPU2D_REG_PEND		0x10
#define GPU2D_REG_EN		0x14
#define GPU2D_REG_CMD_BASE	0x18
#define GPU2D_REG_CMD_SIZE	0x1C
#define GPU2D_REG_CMD_HEAD	0x20
#define GPU2D_REG_CMD_TAIL	0x24
#define GPU2D_REG_FENCE		0x28
#define GPU2D_REG_ERR_AT	0x2C
#define GPU2D_REG_SCAN_CTRL	0x30
#define GPU2D_REG_SCAN_BASE	0x34
#define GPU2D_REG_SCAN_STRIDE	0x38
#define GPU2D_REG_SCAN_WLO	0x3C
#define GPU2D_REG_SCAN_WHI	0x40
#define GPU2D_REG_FRAMES	0x48
#define GPU2D_REG_SIZE		0x50
#define GPU2D_REG_PARAMS	0x54
#define GPU2D_REG_DEC_PARAMS	0x58
#define GPU2D_REG_DEC_LAYOUT	0x5C
#define GPU2D_REG_FB_JPEG	0x60
#define GPU2D_REG_FB_MPEG2	0x64
#define GPU2D_REG_FB_H264	0x68
#define GPU2D_REG_DEC_ERR	0x7C
#define GPU2D_REG_DEC_LAYOUT_JPEG	0x8C
#define GPU2D_REG_DEC_LAYOUT_MPEG2	0x90
#define GPU2D_REG_DEC_LAYOUT_H264	0x94

#define GPU2D_ID_GP2D		0x47503244

#define GPU2D_CTRL_RUN		BIT(0)
#define GPU2D_CTRL_RESET	BIT(1)

#define GPU2D_PEND_CMD		BIT(0)
#define GPU2D_PEND_VSYNC	BIT(1)
#define GPU2D_PEND_FLIP		BIT(2)
#define GPU2D_PEND_ERROR	BIT(3)
#define GPU2D_PEND_ALL		0x7F

#define GPU2D_SCAN_ENABLE	BIT(0)
#define GPU2D_SCAN_COMMIT	BIT(1)
#define GPU2D_SCAN_LAYERS	BIT(2)

/* Opcodes (ip/video/gpu2d/README.md, "Commands"). */
#define GPU2D_OP_NOP		0x00
#define GPU2D_OP_SET_DST	0x01
#define GPU2D_OP_SET_SRC	0x02
#define GPU2D_OP_FILL		0x03
#define GPU2D_OP_COPY		0x04
#define GPU2D_OP_SCALE		0x05
#define GPU2D_OP_FLIP		0x06
#define GPU2D_OP_WAIT_VSYNC	0x07
#define GPU2D_OP_FENCE		0x08
#define GPU2D_OP_BLEND		0x09
#define GPU2D_OP_SET_SRC2	0x0A
#define GPU2D_OP_DEC_START	0x10
#define GPU2D_OP_DEC_WAIT	0x11
#define GPU2D_OP_YUV_BLIT	0x12
#define GPU2D_OP_DEC_RELEASE	0x13

/* SCALE's and YUV_BLIT's FX: two more words. */
#define GPU2D_W0_FX		BIT_ULL(33)
/* The decoder commands' fields ("The decoders", "The commands"). */
#define GPU2D_W0_DEC(w0)	((u32)((w0) >> 8) & 3)
#define GPU2D_W0_SLOT		BIT_ULL(11)
#define GPU2D_W0_LAST		BIT_ULL(12)

/*
 * The watchdog: with work outstanding, a ring whose CMD_HEAD and FENCE
 * have not moved across two looks this far apart is stuck (a DEC_WAIT
 * or DEC_START that can never end), and is reset as an engine error is.
 */
#define GPU2D_HANG_MS		2000

/*
 * The watchdog's interval, GPU2D_HANG_MS unless the command line says
 * otherwise (gpu2d_drv.hang_ms=). For the simulation, whose 10 MHz
 * timebase makes the 2 s interval 20 to 40 million clocks to find a
 * hang: tools/rv64_soc_build.sh sets it in the linux-gpu2d kernel only.
 * A shorter interval takes a single command running longer than it for
 * a hang (README.md, "What a submission may do"); a board leaves it.
 * Read-only at run time; less than 10 is taken as 10.
 */
static unsigned int hang_ms = GPU2D_HANG_MS;
module_param(hang_ms, uint, 0444);
MODULE_PARM_DESC(hang_ms,
		 "watchdog interval in ms (default 2000; a hang is found in one to two intervals)");

static unsigned int gpu2d_hang_ms(void)
{
	return max(hang_ms, 10U);
}

/* The ring: 4 KiB, a power of two so that offsets wrap with a mask. */
#define GPU2D_RING_BYTES	4096

struct gpu2d {
	struct drm_device drm;
	struct drm_crtc crtc;
	/* The primary, then the overlays: bottom to top. */
	struct drm_plane planes[3];
	int nplanes;
	struct drm_encoder encoder;
	struct drm_connector connector;
	struct drm_display_mode mode;
	void __iomem *regs;

	/* The display region: every buffer object and the ring. */
	phys_addr_t region;
	resource_size_t region_size;
	/* Address bits the GPU drives (PARAMS[7:0]). */
	u64 aw_mask;
	/* Bit d: decoder d is built and its slots are placed. */
	u32 decoders;

	/* EN as written; under lock. */
	spinlock_t lock;
	u32 en;
	/* The flip's event, sent at the FLIP interrupt; under event_lock. */
	struct drm_pending_vblank_event *event;

	/* The ring and its submissions; under ring_lock. */
	struct mutex ring_lock;
	u64 *ring;
	dma_addr_t ring_dma;
	u32 tail;
	u32 submitted;
	/* The fences dropped by the last reset: (lost_from, lost_to]. */
	u32 lost_from, lost_to;
	/* The watchdog's last look: CMD_HEAD and FENCE, if it has one. */
	struct delayed_work hang_work;
	bool hang_seen;
	u32 hang_head, hang_fence;

	/* Set by the interrupt. */
	wait_queue_head_t wq;
	u32 completed;
	bool halted;
	/* Halted by the watchdog rather than by the GPU. */
	bool hung;
	u32 err_status, err_at, dec_err;
};

static struct gpu2d *to_gpu2d(struct drm_device *drm)
{
	return container_of(drm, struct gpu2d, drm);
}

static u32 rd(struct gpu2d *g, u32 reg)
{
	return readl(g->regs + reg);
}

static void wr(struct gpu2d *g, u32 reg, u32 val)
{
	writel(val, g->regs + reg);
}

/* a is at or after b, in wrapping fence order. */
static bool seq_ge(u32 a, u32 b)
{
	return (s32)(a - b) >= 0;
}

/* ------------------------------------------------------------------------
 * The interrupt
 */

static irqreturn_t gpu2d_irq(int irq, void *arg)
{
	struct gpu2d *g = arg;
	struct drm_crtc *crtc = &g->crtc;
	u32 pend;

	spin_lock(&g->lock);
	pend = rd(g, GPU2D_REG_PEND) & g->en;
	spin_unlock(&g->lock);
	if (!pend)
		return IRQ_NONE;
	wr(g, GPU2D_REG_PEND, pend);

	if (pend & GPU2D_PEND_VSYNC)
		drm_crtc_handle_vblank(crtc);
	if (pend & GPU2D_PEND_FLIP) {
		spin_lock(&g->drm.event_lock);
		if (g->event) {
			drm_crtc_send_vblank_event(crtc, g->event);
			g->event = NULL;
		}
		spin_unlock(&g->drm.event_lock);
	}
	if (pend & (GPU2D_PEND_CMD | GPU2D_PEND_ERROR)) {
		WRITE_ONCE(g->completed, rd(g, GPU2D_REG_FENCE));
		if (pend & GPU2D_PEND_ERROR) {
			g->err_status = rd(g, GPU2D_REG_STATUS);
			g->err_at = rd(g, GPU2D_REG_ERR_AT);
			g->dec_err = rd(g, GPU2D_REG_DEC_ERR);
			WRITE_ONCE(g->halted, true);
		}
		wake_up_all(&g->wq);
	}
	return IRQ_HANDLED;
}

static void gpu2d_set_en(struct gpu2d *g, u32 set, u32 clear)
{
	unsigned long flags;

	spin_lock_irqsave(&g->lock, flags);
	/* A stale event of a source being enabled must not fire at once. */
	if (set)
		wr(g, GPU2D_REG_PEND, set);
	g->en = (g->en & ~clear) | set;
	wr(g, GPU2D_REG_EN, g->en);
	spin_unlock_irqrestore(&g->lock, flags);
}

/* ------------------------------------------------------------------------
 * The display
 *
 * Three planes on the one CRTC, in a fixed order from the bottom: the
 * primary (zpos 0) and, when the GPU has display layers, two overlays
 * (zpos 1 and 2). The GPU shows one of two things:
 *
 *   - the framebuffer scanout (SCAN_BASE, SCAN_STRIDE), when the primary
 *     is the only plane visible: the display as it was before layers;
 *   - its layer mode (SCAN_CTRL.LAYERS) otherwise: the visible planes,
 *     from the bottom, become layer 0 and layer 1 over a black
 *     background. At most two planes can be visible at once.
 *
 * A layer is a window onto an RGB565 surface with a 16.16 origin and 1.16
 * steps, so an overlay takes a source rectangle (16.16) scaled to a CRTC
 * rectangle of any position, from just over 0.5x up, with the standard
 * "alpha" and "SCALING_FILTER" properties (bilinear by default, or
 * nearest). The primary is shown at 1:1 and opaque, as the scanout would.
 * Everything is pending in the GPU and taken at once at the next frame
 * event after COMMIT, so a commit never shows half applied.
 */

/* Layer registers (ip/video/gpu2d/README.md, "Display layers"). */
#define GPU2D_REG_LAYER_BG	0x88
#define GPU2D_LAYER_REG(n, off)	(0xA0 + 0x20 * (n) + (off))
#define GPU2D_L_CTRL		0x00
#define GPU2D_L_BASE		0x04
#define GPU2D_L_STRIDE		0x08
#define GPU2D_L_SIZE		0x0C
#define GPU2D_L_X		0x10
#define GPU2D_L_Y		0x14
#define GPU2D_L_DX		0x18
#define GPU2D_L_DY		0x1C

#define GPU2D_L_ENABLE		BIT(0)
#define GPU2D_L_BILINEAR	BIT(1)
/* Ln_DX and Ln_DY are 1.16: a step below 2. */
#define GPU2D_L_STEP_MAX	0x1FFFF
/* Ln_SIZE: 15 bits each way. */
#define GPU2D_L_SIZE_MAX	32767

/* One layer's registers, as gpu2d_layer_fit() works them out. */
struct gpu2d_layer {
	u32 ctrl, base, stride, size, dx, dy;
	s32 x, y;
};

/* Where layer step `d` from origin `o` samples output pixel i (16.16). */
static s64 gpu2d_sample(s64 o, u32 d, s64 i)
{
	return o + (d >> 1) + i * d;
}

static bool gpu2d_covers(s64 o, u32 d, s64 i, u32 extent)
{
	s64 u = gpu2d_sample(o, d, i);

	return u >= 0 && u < (s64)extent << 16;
}

/*
 * One axis of a layer: the source span [s, s + sw) (16.16) shown on the
 * CRTC span [c, c + cw) of a screen `screen` pixels long, from a surface
 * `limit` pixels long. Works out the window's first pixel `*first`
 * (a multiple of `align`), its length `*len`, the origin `*o` and the
 * step `*d`, and refuses what the GPU would show differently: a layer
 * covers the output pixels whose sample falls inside its window, so on
 * an edge of the CRTC rectangle that is on the screen, the window must
 * end where the source rectangle does, to the pixel. On an edge off the
 * screen, anything the window covers past it is off the screen too.
 */
static int gpu2d_axis(u32 s, u32 sw, s32 c, u32 cw, u32 screen, u32 limit,
		      u32 align, u32 *first, u32 *len, s32 *o, u32 *d)
{
	u32 lo, hi;
	s64 origin;

	if (!sw || !cw)
		return -EINVAL;
	*d = sw / cw;
	if (*d < 1 || *d > GPU2D_L_STEP_MAX)
		return -ERANGE;
	lo = (s >> 16) & ~(align - 1);
	hi = min_t(u64, DIV_ROUND_UP((u64)s + sw, 0x10000), limit);
	if (hi <= lo || hi - lo > GPU2D_L_SIZE_MAX)
		return -EINVAL;
	origin = (s64)s - ((s64)lo << 16) - (s64)c * *d;
	if (origin < S32_MIN || origin > S32_MAX)
		return -ERANGE;
	*first = lo;
	*len = hi - lo;
	*o = origin;
	if (c > 0 && gpu2d_covers(origin, *d, (s64)c - 1, *len))
		return -EDOM;
	if ((s64)c + cw < screen && gpu2d_covers(origin, *d, (s64)c + cw, *len))
		return -EDOM;
	if (!gpu2d_covers(origin, *d, c, *len) ||
	    !gpu2d_covers(origin, *d, (s64)c + cw - 1, *len))
		return -EDOM;
	return 0;
}

/*
 * The layer that shows plane state `s` (visible, with a framebuffer).
 * The primary is shown at 1:1, at the whole pixel its source starts at,
 * as the scanout shows it.
 */
static int gpu2d_layer_fit(struct gpu2d *g, const struct drm_plane_state *s,
			   bool primary, struct gpu2d_layer *l)
{
	struct drm_framebuffer *fb = s->fb;
	u32 sx = s->src_x, sy = s->src_y;
	u32 c0, r0, w, h, pitch = fb->pitches[0];
	u64 base;
	u8 alpha;
	int ret;

	base = drm_fb_dma_get_gem_obj(fb, 0)->dma_addr + fb->offsets[0];
	/*
	 * SCAN_STRIDE and Ln_STRIDE are [15:3]; Ln_BASE is doubleword
	 * aligned, and a pitch of eights keeps every row so.
	 */
	if (base & 7 || pitch % 8 || pitch > 0xFFF8)
		return -EINVAL;
	if (primary) {
		sx &= ~0xFFFFu;
		sy &= ~0xFFFFu;
	}
	/* The window's first column on a doubleword: four pixels. */
	ret = gpu2d_axis(sx, s->src_w, s->crtc_x, s->crtc_w, g->mode.hdisplay,
			 fb->width, 4, &c0, &w, &l->x, &l->dx);
	if (ret)
		return ret;
	ret = gpu2d_axis(sy, s->src_h, s->crtc_y, s->crtc_h, g->mode.vdisplay,
			 fb->height, 1, &r0, &h, &l->y, &l->dy);
	if (ret)
		return ret;
	l->base = (u32)(base + (u64)r0 * pitch + 2 * c0);
	l->stride = pitch;
	l->size = w | h << 16;
	alpha = primary ? 255 : s->alpha >> 8;
	l->ctrl = GPU2D_L_ENABLE | (u32)alpha << 8;
	if (!primary && s->scaling_filter != DRM_SCALING_FILTER_NEAREST_NEIGHBOR)
		l->ctrl |= GPU2D_L_BILINEAR;
	return 0;
}

static enum drm_mode_status gpu2d_crtc_mode_valid(struct drm_crtc *crtc,
						  const struct drm_display_mode *mode)
{
	struct gpu2d *g = to_gpu2d(crtc->dev);

	if (mode->hdisplay != g->mode.hdisplay || mode->vdisplay != g->mode.vdisplay)
		return MODE_BAD;
	return MODE_OK;
}

static int gpu2d_plane_atomic_check(struct drm_plane *plane,
				    struct drm_atomic_commit *state)
{
	struct gpu2d *g = to_gpu2d(plane->dev);
	struct drm_plane_state *ps = drm_atomic_get_new_plane_state(state, plane);
	struct drm_crtc_state *cs = NULL;
	bool primary = plane->type == DRM_PLANE_TYPE_PRIMARY;
	struct gpu2d_layer l;
	int ret;

	if (ps->crtc)
		cs = drm_atomic_get_new_crtc_state(state, ps->crtc);
	if (primary)
		ret = drm_atomic_helper_check_plane_state(ps, cs, DRM_PLANE_NO_SCALING,
							  DRM_PLANE_NO_SCALING, false, true);
	else
		ret = drm_atomic_helper_check_plane_state(ps, cs, 1, GPU2D_L_STEP_MAX,
							  true, true);
	if (ret || !ps->visible)
		return ret;
	ret = gpu2d_layer_fit(g, ps, primary, &l);
	if (ret)
		drm_dbg_kms(plane->dev, "[PLANE:%d] source " DRM_RECT_FP_FMT
			    " on CRTC " DRM_RECT_FMT " cannot be a layer: %d\n",
			    plane->base.id, DRM_RECT_FP_ARG(&ps->src),
			    DRM_RECT_ARG(&ps->dst), ret);
	return ret ? -EINVAL : 0;
}

/* Everything is written at the CRTC's flush, all planes at once. */
static void gpu2d_plane_atomic_update(struct drm_plane *plane,
				      struct drm_atomic_commit *state)
{
}

static const struct drm_plane_helper_funcs gpu2d_plane_helper_funcs = {
	.atomic_check = gpu2d_plane_atomic_check,
	.atomic_update = gpu2d_plane_atomic_update,
};

static const struct drm_plane_funcs gpu2d_plane_funcs = {
	.update_plane = drm_atomic_helper_update_plane,
	.disable_plane = drm_atomic_helper_disable_plane,
	.destroy = drm_plane_cleanup,
	.reset = drm_atomic_helper_plane_reset,
	.atomic_duplicate_state = drm_atomic_helper_plane_duplicate_state,
	.atomic_destroy_state = drm_atomic_helper_plane_destroy_state,
};

/* At most two planes visible: the GPU has two layers. */
static int gpu2d_crtc_atomic_check(struct drm_crtc *crtc,
				   struct drm_atomic_commit *state)
{
	struct drm_crtc_state *cs = drm_atomic_get_new_crtc_state(state, crtc);
	const struct drm_plane_state *ps;
	struct drm_plane *plane;
	int visible = 0;

	if (!cs->active)
		return 0;
	drm_atomic_crtc_state_for_each_plane_state(plane, ps, cs)
		visible += ps->visible;
	if (visible > 2) {
		drm_dbg_kms(crtc->dev, "%d planes visible; the GPU composes two\n", visible);
		return -EINVAL;
	}
	return 0;
}

/*
 * Writes the pending configuration for the planes as they now are and
 * returns SCAN_CTRL's value for it (without COMMIT).
 */
static u32 gpu2d_program(struct gpu2d *g)
{
	const struct drm_plane_state *shown[2];
	struct gpu2d_layer l;
	int n = 0, i;

	for (i = 0; i < g->nplanes; i++) {
		const struct drm_plane_state *ps = g->planes[i].state;

		if (ps->crtc != &g->crtc || !ps->visible || !ps->fb)
			continue;
		if (WARN_ON(n == 2))
			break;
		shown[n++] = ps;
	}
	if (n == 1 && shown[0]->plane == &g->planes[0]) {
		const struct drm_plane_state *ps = shown[0];
		struct drm_plane_state *mut = g->planes[0].state;

		wr(g, GPU2D_REG_SCAN_BASE, (u32)drm_fb_dma_get_gem_addr(ps->fb, mut, 0));
		wr(g, GPU2D_REG_SCAN_STRIDE, ps->fb->pitches[0]);
		wr(g, GPU2D_REG_SCAN_WLO, 0);
		wr(g, GPU2D_REG_SCAN_WHI, 0);
		return GPU2D_SCAN_ENABLE;
	}
	wr(g, GPU2D_REG_LAYER_BG, 0);
	for (i = 0; i < 2; i++) {
		if (i >= n || WARN_ON(gpu2d_layer_fit(g, shown[i],
						      shown[i]->plane == &g->planes[0], &l))) {
			wr(g, GPU2D_LAYER_REG(i, GPU2D_L_CTRL), 0);
			continue;
		}
		wr(g, GPU2D_LAYER_REG(i, GPU2D_L_BASE), l.base);
		wr(g, GPU2D_LAYER_REG(i, GPU2D_L_STRIDE), l.stride);
		wr(g, GPU2D_LAYER_REG(i, GPU2D_L_SIZE), l.size);
		wr(g, GPU2D_LAYER_REG(i, GPU2D_L_X), (u32)l.x);
		wr(g, GPU2D_LAYER_REG(i, GPU2D_L_Y), (u32)l.y);
		wr(g, GPU2D_LAYER_REG(i, GPU2D_L_DX), l.dx);
		wr(g, GPU2D_LAYER_REG(i, GPU2D_L_DY), l.dy);
		wr(g, GPU2D_LAYER_REG(i, GPU2D_L_CTRL), l.ctrl);
	}
	return GPU2D_SCAN_ENABLE | GPU2D_SCAN_LAYERS;
}

/*
 * After every plane's update: the whole configuration, then COMMIT; the
 * GPU takes it at the next frame event and the FLIP interrupt sends the
 * commit's event. Both under event_lock, so that the interrupt cannot
 * see the flip before the event is in place.
 */
static void gpu2d_crtc_atomic_flush(struct drm_crtc *crtc,
				    struct drm_atomic_commit *state)
{
	struct gpu2d *g = to_gpu2d(crtc->dev);
	struct drm_pending_vblank_event *event;
	u32 ctrl;

	spin_lock_irq(&g->drm.event_lock);
	event = crtc->state->event;
	crtc->state->event = NULL;
	if (crtc->state->active) {
		ctrl = gpu2d_program(g);
		if (event) {
			WARN_ON(g->event);
			g->event = event;
			event = NULL;
		}
		wr(g, GPU2D_REG_SCAN_CTRL, ctrl | GPU2D_SCAN_COMMIT);
	}
	if (event)
		drm_crtc_send_vblank_event(crtc, event);
	spin_unlock_irq(&g->drm.event_lock);
}

static void gpu2d_crtc_atomic_enable(struct drm_crtc *crtc,
				     struct drm_atomic_commit *state)
{
	/* The flush, which runs first, has written ENABLE and COMMIT. */
	drm_crtc_vblank_on(crtc);
}

static void gpu2d_crtc_atomic_disable(struct drm_crtc *crtc,
				      struct drm_atomic_commit *state)
{
	struct gpu2d *g = to_gpu2d(crtc->dev);

	drm_crtc_vblank_off(crtc);
	wr(g, GPU2D_REG_SCAN_CTRL, GPU2D_SCAN_COMMIT);
}

static const struct drm_crtc_helper_funcs gpu2d_crtc_helper_funcs = {
	.mode_valid = gpu2d_crtc_mode_valid,
	.atomic_check = gpu2d_crtc_atomic_check,
	.atomic_flush = gpu2d_crtc_atomic_flush,
	.atomic_enable = gpu2d_crtc_atomic_enable,
	.atomic_disable = gpu2d_crtc_atomic_disable,
};

static int gpu2d_enable_vblank(struct drm_crtc *crtc)
{
	gpu2d_set_en(to_gpu2d(crtc->dev), GPU2D_PEND_VSYNC, 0);
	return 0;
}

static void gpu2d_disable_vblank(struct drm_crtc *crtc)
{
	gpu2d_set_en(to_gpu2d(crtc->dev), 0, GPU2D_PEND_VSYNC);
}

static const struct drm_crtc_funcs gpu2d_crtc_funcs = {
	.reset = drm_atomic_helper_crtc_reset,
	.destroy = drm_crtc_cleanup,
	.set_config = drm_atomic_helper_set_config,
	.page_flip = drm_atomic_helper_page_flip,
	.atomic_duplicate_state = drm_atomic_helper_crtc_duplicate_state,
	.atomic_destroy_state = drm_atomic_helper_crtc_destroy_state,
	.enable_vblank = gpu2d_enable_vblank,
	.disable_vblank = gpu2d_disable_vblank,
};

static const u32 gpu2d_formats[] = { DRM_FORMAT_RGB565 };

static int gpu2d_get_modes(struct drm_connector *connector)
{
	struct gpu2d *g = to_gpu2d(connector->dev);
	struct drm_display_mode *mode;

	mode = drm_mode_duplicate(connector->dev, &g->mode);
	if (!mode)
		return 0;
	mode->type |= DRM_MODE_TYPE_PREFERRED;
	drm_mode_set_name(mode);
	drm_mode_probed_add(connector, mode);
	return 1;
}

static const struct drm_connector_helper_funcs gpu2d_connector_helper_funcs = {
	.get_modes = gpu2d_get_modes,
};

static const struct drm_connector_funcs gpu2d_connector_funcs = {
	.reset = drm_atomic_helper_connector_reset,
	.fill_modes = drm_helper_probe_single_connector_modes,
	.destroy = drm_connector_cleanup,
	.atomic_duplicate_state = drm_atomic_helper_connector_duplicate_state,
	.atomic_destroy_state = drm_atomic_helper_connector_destroy_state,
};

static const struct drm_mode_config_funcs gpu2d_mode_config_funcs = {
	.fb_create = drm_gem_fb_create,
	.atomic_check = drm_atomic_helper_check,
	.atomic_commit = drm_atomic_helper_commit,
};

/* SCAN_STRIDE and the commands' strides want a multiple of 8. */
static int gpu2d_dumb_create(struct drm_file *file, struct drm_device *drm,
			     struct drm_mode_create_dumb *args)
{
	int ret = drm_mode_size_dumb(drm, args, 8, 0);

	if (ret)
		return ret;
	return drm_gem_dma_dumb_create_internal(file, drm, args);
}

/*
 * The planes, the CRTC, an encoder and the connector. The overlays only
 * when the GPU has layers (`layers`).
 */
static int gpu2d_kms_init(struct gpu2d *g, bool layers)
{
	struct drm_device *drm = &g->drm;
	int ret, i;

	g->nplanes = layers ? 3 : 1;
	for (i = 0; i < g->nplanes; i++) {
		struct drm_plane *p = &g->planes[i];

		ret = drm_universal_plane_init(drm, p, 1, &gpu2d_plane_funcs,
					       gpu2d_formats, ARRAY_SIZE(gpu2d_formats),
					       NULL, i ? DRM_PLANE_TYPE_OVERLAY :
					       DRM_PLANE_TYPE_PRIMARY, NULL);
		if (ret)
			return ret;
		drm_plane_helper_add(p, &gpu2d_plane_helper_funcs);
		ret = drm_plane_create_zpos_immutable_property(p, i);
		if (ret)
			return ret;
		if (!i)
			continue;
		ret = drm_plane_create_alpha_property(p);
		if (ret)
			return ret;
		ret = drm_plane_create_scaling_filter_property(p,
			BIT(DRM_SCALING_FILTER_DEFAULT) |
			BIT(DRM_SCALING_FILTER_NEAREST_NEIGHBOR));
		if (ret)
			return ret;
	}
	ret = drm_crtc_init_with_planes(drm, &g->crtc, &g->planes[0], NULL,
					&gpu2d_crtc_funcs, NULL);
	if (ret)
		return ret;
	drm_crtc_helper_add(&g->crtc, &gpu2d_crtc_helper_funcs);
	ret = drm_simple_encoder_init(drm, &g->encoder, DRM_MODE_ENCODER_VIRTUAL);
	if (ret)
		return ret;
	g->encoder.possible_crtcs = drm_crtc_mask(&g->crtc);
	drm_connector_helper_add(&g->connector, &gpu2d_connector_helper_funcs);
	ret = drm_connector_init(drm, &g->connector, &gpu2d_connector_funcs,
				 DRM_MODE_CONNECTOR_VIRTUAL);
	if (ret)
		return ret;
	return drm_connector_attach_encoder(&g->connector, &g->encoder);
}

/* ------------------------------------------------------------------------
 * The command ring
 */

/* Whether [lo, hi) is in the display region and off the ring. */
static bool gpu2d_range_ok(struct gpu2d *g, u64 lo, u64 hi)
{
	u64 rlo = g->region & g->aw_mask, rhi = rlo + g->region_size;
	u64 klo = g->ring_dma & g->aw_mask, khi = klo + GPU2D_RING_BYTES;

	if (hi <= lo)
		return true;
	if (lo < rlo || hi > rhi)
		return false;
	return hi <= klo || lo >= khi;
}

/* A surface {base, stride, width, height} (SET_DST, SET_SRC, SET_SRC2). */
static bool gpu2d_surface_ok(struct gpu2d *g, u64 w0, u64 w1)
{
	u64 base = (w0 >> 32) & g->aw_mask & ~1ULL;
	u64 stride = w1 & 0xFFFE;
	u64 width = (w1 >> 16) & 0xFFFF, height = (w1 >> 32) & 0xFFFF;

	if (!width || !height)
		return true;
	return gpu2d_range_ok(g, base, base + stride * (height - 1) + 2 * width);
}

/*
 * Every command of `n` doublewords whole, known and allowed, and every
 * address it carries inside the display region and off the ring. The
 * engine's surfaces persist between submissions, so this keeps every
 * surface it can hold to the same rule.
 *
 * The decoder commands, within the one submission (README.md, "What a
 * submission may do"):
 *
 *   - each names a decoder that is built and whose slots the driver
 *     placed (`decoders`): never one whose frame base was not set;
 *   - DEC_START is a whole stream (LAST set), of at least one byte, and
 *     the doublewords its DMA reads -- every one that holds a byte of
 *     [at, at + len), whole: gpu2d_dec.v reads a doubleword a request --
 *     are in the display region and off the ring;
 *   - DEC_WAIT follows a DEC_START of its decoder in this submission, so
 *     that it never waits on a decoder with no stream (which lasts until
 *     a RESET), and takes at most one picture at a time;
 *   - YUV_BLIT and DEC_RELEASE name the current picture only (SLOT
 *     clear): the slots are not the client's to name. They come between
 *     the DEC_WAIT and its DEC_RELEASE;
 *   - every DEC_WAIT is given back by a DEC_RELEASE before the next
 *     DEC_WAIT of its decoder and before the submission ends, so that no
 *     slot is held from one submission to the next.
 */
static int gpu2d_validate(struct gpu2d *g, const u64 *c, u32 n)
{
	u32 i = 0, len, dec, started = 0, held = 0;

	while (i < n) {
		u64 w0 = c[i];

		dec = GPU2D_W0_DEC(w0);
		switch (w0 & 0xFF) {
		case GPU2D_OP_NOP:
		case GPU2D_OP_WAIT_VSYNC:
			len = 1;
			break;
		case GPU2D_OP_SET_DST:
		case GPU2D_OP_SET_SRC:
		case GPU2D_OP_SET_SRC2:
			len = 2;
			if (i + len <= n && !gpu2d_surface_ok(g, w0, c[i + 1]))
				return -EINVAL;
			break;
		case GPU2D_OP_FILL:
			len = 2;
			break;
		case GPU2D_OP_COPY:
		case GPU2D_OP_BLEND:
			len = 3;
			break;
		case GPU2D_OP_SCALE:
			len = (w0 & GPU2D_W0_FX) ? 5 : 3;
			break;
		case GPU2D_OP_DEC_START:
			len = 2;
			if (i + len <= n) {
				u64 at = (w0 >> 32) & g->aw_mask;
				u64 bytes = c[i + 1] & 0xFFFFFFFF;

				if (!(g->decoders & BIT(dec)) || !(w0 & GPU2D_W0_LAST) || !bytes ||
				    !gpu2d_range_ok(g, at & ~7ULL, ALIGN(at + bytes, 8)))
					return -EINVAL;
				started |= BIT(dec);
			}
			break;
		case GPU2D_OP_DEC_WAIT:
			len = 1;
			if (!(started & BIT(dec)) || (held & BIT(dec)))
				return -EINVAL;
			held |= BIT(dec);
			break;
		case GPU2D_OP_YUV_BLIT:
			len = (w0 & GPU2D_W0_FX) ? 5 : 3;
			if ((w0 & GPU2D_W0_SLOT) || !(held & BIT(dec)))
				return -EINVAL;
			break;
		case GPU2D_OP_DEC_RELEASE:
			len = 1;
			if ((w0 & GPU2D_W0_SLOT) || !(held & BIT(dec)))
				return -EINVAL;
			held &= ~BIT(dec);
			break;
		default:
			/* FENCE and FLIP are the driver's; the rest unknown. */
			return -EINVAL;
		}
		if (len > n - i)
			return -EINVAL;
		i += len;
	}
	return held ? -EINVAL : 0;
}

static u32 gpu2d_space(struct gpu2d *g)
{
	u32 head = rd(g, GPU2D_REG_CMD_HEAD) & 0xFFF8;

	return (head - g->tail - 8) & (GPU2D_RING_BYTES - 1);
}

/*
 * After an ERROR, or the watchdog finding the ring stuck: reset the
 * engine (and the decoders, which RESET resets with it), drop what was
 * queued after the fault, start again at offset 0. Under ring_lock.
 */
static void gpu2d_recover(struct gpu2d *g)
{
	u32 v, code = (g->err_status >> 8) & 7;
	int ret;

	if (!READ_ONCE(g->halted))
		return;
	if (g->hung)
		drm_warn(&g->drm, "engine stuck at ring offset 0x%x for %u ms; resetting\n",
			 g->err_at & 0xFFF8, 2 * gpu2d_hang_ms());
	else if (code == 5)
		drm_warn(&g->drm, "engine halted: error 5 at ring offset 0x%x, decoder %u refused its stream (status 0x%02x); resetting\n",
			 g->err_at & 0xFFF8, (g->dec_err >> 8) & 3, g->dec_err & 0xFF);
	else
		drm_warn(&g->drm, "engine halted: error %u at ring offset 0x%x; resetting\n",
			 code, g->err_at & 0xFFF8);
	wr(g, GPU2D_REG_CTRL, GPU2D_CTRL_RESET | GPU2D_CTRL_RUN);
	ret = readl_poll_timeout(g->regs + GPU2D_REG_CTRL, v,
				 !(v & GPU2D_CTRL_RESET), 10, 100000);
	if (ret)
		drm_err(&g->drm, "the engine's reset did not end\n");
	g->tail = 0;
	g->lost_from = READ_ONCE(g->completed);
	g->lost_to = g->submitted;
	WRITE_ONCE(g->completed, g->submitted);
	g->hung = false;
	g->hang_seen = false;
	WRITE_ONCE(g->halted, false);
	wake_up_all(&g->wq);
}

/*
 * The watchdog, armed by every submission: while a fence is outstanding
 * it looks at CMD_HEAD and FENCE every hang_ms, and if neither has
 * moved since its last look it halts the ring as an ERROR would, for the
 * next submitter or waiter to reset. The validator keeps a submission
 * from waiting on a decoder with no stream, but not every way a decoder
 * can stop taking a stream (README.md, "What a submission may do").
 */
static void gpu2d_hang_check(struct work_struct *work)
{
	struct gpu2d *g = container_of(to_delayed_work(work), struct gpu2d, hang_work);
	u32 head, fence;

	mutex_lock(&g->ring_lock);
	if (READ_ONCE(g->halted) || seq_ge(READ_ONCE(g->completed), g->submitted)) {
		g->hang_seen = false;
		goto out;
	}
	head = rd(g, GPU2D_REG_CMD_HEAD) & 0xFFF8;
	fence = rd(g, GPU2D_REG_FENCE);
	if (g->hang_seen && head == g->hang_head && fence == g->hang_fence) {
		g->hung = true;
		g->err_at = head;
		WRITE_ONCE(g->completed, fence);
		WRITE_ONCE(g->halted, true);
		wake_up_all(&g->wq);
		goto out;
	}
	g->hang_seen = true;
	g->hang_head = head;
	g->hang_fence = fence;
	queue_delayed_work(system_dfl_wq, &g->hang_work, msecs_to_jiffies(gpu2d_hang_ms()));
out:
	mutex_unlock(&g->ring_lock);
}

static int gpu2d_submit_ioctl(struct drm_device *drm, void *data,
			      struct drm_file *file)
{
	struct gpu2d *g = to_gpu2d(drm);
	struct drm_gpu2d_submit *args = data;
	u32 n = args->size / 8, i;
	u64 *cmds;
	int ret;

	if (args->flags || args->pad || !args->size || args->size % 8 ||
	    args->size > GPU2D_SUBMIT_MAX)
		return -EINVAL;
	cmds = memdup_user(u64_to_user_ptr(args->commands), args->size);
	if (IS_ERR(cmds))
		return PTR_ERR(cmds);
	ret = gpu2d_validate(g, cmds, n);
	if (ret)
		goto out;

	mutex_lock(&g->ring_lock);
	for (;;) {
		gpu2d_recover(g);
		if (gpu2d_space(g) >= args->size + 8)
			break;
		mutex_unlock(&g->ring_lock);
		ret = wait_event_interruptible(g->wq,
			READ_ONCE(g->halted) || gpu2d_space(g) >= args->size + 8);
		if (ret)
			goto out;
		mutex_lock(&g->ring_lock);
	}
	for (i = 0; i < n; i++) {
		WRITE_ONCE(g->ring[g->tail / 8], cmds[i]);
		g->tail = (g->tail + 8) & (GPU2D_RING_BYTES - 1);
	}
	g->submitted++;
	WRITE_ONCE(g->ring[g->tail / 8], GPU2D_OP_FENCE | (u64)g->submitted << 32);
	g->tail = (g->tail + 8) & (GPU2D_RING_BYTES - 1);
	/* writel orders the ring's stores before it. */
	wr(g, GPU2D_REG_CMD_TAIL, g->tail);
	args->fence = g->submitted;
	/* Already queued: a no-op, and its next look still sees this work. */
	queue_delayed_work(system_dfl_wq, &g->hang_work, msecs_to_jiffies(gpu2d_hang_ms()));
	mutex_unlock(&g->ring_lock);
out:
	kfree(cmds);
	return ret;
}

static int gpu2d_wait_ioctl(struct drm_device *drm, void *data,
			    struct drm_file *file)
{
	struct gpu2d *g = to_gpu2d(drm);
	struct drm_gpu2d_wait *args = data;
	u32 f = args->fence;
	long left;
	int ret = 0;

	if (args->flags || args->timeout_ns < 0)
		return -EINVAL;
	left = wait_event_interruptible_timeout(g->wq,
		seq_ge(READ_ONCE(g->completed), f) || READ_ONCE(g->halted),
		nsecs_to_jiffies(args->timeout_ns));
	if (left < 0)
		return left;

	mutex_lock(&g->ring_lock);
	gpu2d_recover(g);
	if (!seq_ge(g->submitted, f))
		ret = -EINVAL;
	else if (seq_ge(f, g->lost_from + 1) && seq_ge(g->lost_to, f))
		ret = -EIO;
	else if (!seq_ge(READ_ONCE(g->completed), f))
		ret = -ETIME;
	mutex_unlock(&g->ring_lock);
	return ret;
}

static int gpu2d_gem_info_ioctl(struct drm_device *drm, void *data,
				struct drm_file *file)
{
	struct drm_gpu2d_gem_info *args = data;
	struct drm_gem_object *obj;

	if (args->pad)
		return -EINVAL;
	obj = drm_gem_object_lookup(file, args->handle);
	if (!obj)
		return -ENOENT;
	args->address = to_drm_gem_dma_obj(obj)->dma_addr;
	args->size = obj->size;
	drm_gem_object_put(obj);
	return 0;
}

static int gpu2d_get_param_ioctl(struct drm_device *drm, void *data,
				 struct drm_file *file)
{
	struct gpu2d *g = to_gpu2d(drm);
	struct drm_gpu2d_get_param *args = data;
	u32 version = rd(g, GPU2D_REG_VERSION) & 0xFFFF;
	u32 decp = rd(g, GPU2D_REG_DEC_PARAMS);
	u32 dec;

	if (args->pad)
		return -EINVAL;
	switch (args->param) {
	case GPU2D_PARAM_VERSION:
		args->value = version;
		return 0;
	case GPU2D_PARAM_DEC_PARAMS:
		args->value = decp;
		return 0;
	case GPU2D_PARAM_DECODERS:
		args->value = g->decoders;
		return 0;
	case GPU2D_PARAM_LAYOUT_JPEG:
	case GPU2D_PARAM_LAYOUT_MPEG2:
	case GPU2D_PARAM_LAYOUT_H264:
		dec = args->param - GPU2D_PARAM_LAYOUT_JPEG;
		if (!(decp & BIT(dec)))
			args->value = 0;
		else if (version >= 5)
			args->value = rd(g, GPU2D_REG_DEC_LAYOUT_JPEG + 4 * dec);
		else
			args->value = rd(g, GPU2D_REG_DEC_LAYOUT);
		return 0;
	}
	return -EINVAL;
}

static const struct drm_ioctl_desc gpu2d_ioctls[] = {
	DRM_IOCTL_DEF_DRV(GPU2D_SUBMIT, gpu2d_submit_ioctl, 0),
	DRM_IOCTL_DEF_DRV(GPU2D_WAIT, gpu2d_wait_ioctl, 0),
	DRM_IOCTL_DEF_DRV(GPU2D_GEM_INFO, gpu2d_gem_info_ioctl, 0),
	DRM_IOCTL_DEF_DRV(GPU2D_GET_PARAM, gpu2d_get_param_ioctl, 0),
};

DEFINE_DRM_GEM_DMA_FOPS(gpu2d_fops);

static const struct drm_driver gpu2d_driver = {
	.driver_features = DRIVER_MODESET | DRIVER_GEM | DRIVER_ATOMIC,
	.name = "gpu2d",
	.desc = "Reticle gpu2d",
	.major = 1,
	.minor = 0,
	.fops = &gpu2d_fops,
	.ioctls = gpu2d_ioctls,
	.num_ioctls = ARRAY_SIZE(gpu2d_ioctls),
	DRM_GEM_DMA_DRIVER_OPS_WITH_DUMB_CREATE(gpu2d_dumb_create),
	DRM_FBDEV_DMA_DRIVER_OPS,
};

/* ------------------------------------------------------------------------
 * Probe
 */

/*
 * Each built decoder's slots at the start of its own region, named
 * "jpeg", "mpeg2" or "h264" in memory-region-names, as sw/gpu_demo.c and
 * sw/album.c place them. A decoder without a region large enough for its
 * slots is left unset, with a warning: the display does not need it.
 */
static void gpu2d_place_slots(struct gpu2d *g, struct device *dev)
{
	static const u32 fb_reg[3] = {
		GPU2D_REG_FB_JPEG, GPU2D_REG_FB_MPEG2, GPU2D_REG_FB_H264,
	};
	static const u32 layout_reg[3] = {
		GPU2D_REG_DEC_LAYOUT_JPEG, GPU2D_REG_DEC_LAYOUT_MPEG2,
		GPU2D_REG_DEC_LAYOUT_H264,
	};
	static const char *const name[3] = { "jpeg", "mpeg2", "h264" };
	u32 decp = rd(g, GPU2D_REG_DEC_PARAMS);
	u32 version = rd(g, GPU2D_REG_VERSION) & 0xFFFF;
	struct resource res;
	u64 need, slot;
	int d;

	for (d = 0; d < 3; d++) {
		if (!(decp & BIT(d)))
			continue;
		/*
		 * From version 5 each decoder has its own frame layout;
		 * DEC_LAYOUT is then the largest of them, and before 5 the
		 * one layout every decoder shares.
		 */
		slot = (u64)((rd(g, version >= 5 ? layout_reg[d] : GPU2D_REG_DEC_LAYOUT)
			      >> 16) & 0x1FFF) * 4096;
		need = (u64)((decp >> (8 + 8 * d)) & 0x1F) * slot;
		if (of_reserved_mem_region_to_resource_byname(dev->of_node, name[d], &res)) {
			dev_warn(dev, "no \"%s\" memory-region: that decoder is not set up\n",
				 name[d]);
			continue;
		}
		if (resource_size(&res) < need) {
			dev_warn(dev, "\"%s\" holds %llu bytes, its slots need %llu: not set up\n",
				 name[d], (u64)resource_size(&res), need);
			continue;
		}
		wr(g, fb_reg[d], (u32)res.start);
		g->decoders |= BIT(d);
	}
}

static void gpu2d_quiet(void *arg)
{
	struct gpu2d *g = arg;

	wr(g, GPU2D_REG_EN, 0);
	wr(g, GPU2D_REG_CTRL, 0);
}

static void gpu2d_release_pool(void *dev)
{
	dma_release_coherent_memory(dev);
}

static int gpu2d_probe(struct platform_device *pdev)
{
	struct device *dev = &pdev->dev;
	struct drm_display_mode mode = {
		DRM_SIMPLE_MODE(1, 1, 0, 0),
	};
	struct resource res;
	struct gpu2d *g;
	struct drm_device *drm;
	u32 id, version, size, params, v;
	bool layers = false;
	int irq, ret;

	g = devm_drm_dev_alloc(dev, &gpu2d_driver, struct gpu2d, drm);
	if (IS_ERR(g))
		return PTR_ERR(g);
	drm = &g->drm;
	spin_lock_init(&g->lock);
	init_waitqueue_head(&g->wq);
	ret = drmm_mutex_init(drm, &g->ring_lock);
	if (ret)
		return ret;

	g->regs = devm_platform_ioremap_resource(pdev, 0);
	if (IS_ERR(g->regs))
		return PTR_ERR(g->regs);
	id = rd(g, GPU2D_REG_ID);
	if (id != GPU2D_ID_GP2D) {
		dev_err(dev, "ID reads 0x%08x, not gpu2d's 0x%08x\n", id, GPU2D_ID_GP2D);
		return -ENODEV;
	}
	ret = devm_add_action_or_reset(dev, gpu2d_quiet, g);
	if (ret)
		return ret;
	version = rd(g, GPU2D_REG_VERSION) & 0xFFFF;
	/* Layers: version 4 on, and SCAN_CTRL[2] holds a one (it reads 0 in
	 * a build without them). Pending only, with the display off: no
	 * COMMIT, so nothing is shown. */
	if (version >= 4) {
		wr(g, GPU2D_REG_SCAN_CTRL, GPU2D_SCAN_LAYERS);
		layers = rd(g, GPU2D_REG_SCAN_CTRL) & GPU2D_SCAN_LAYERS;
		wr(g, GPU2D_REG_SCAN_CTRL, 0);
	}
	size = rd(g, GPU2D_REG_SIZE);
	params = rd(g, GPU2D_REG_PARAMS);
	g->aw_mask = (params & 0xFF) >= 64 ? ~0ULL : (1ULL << (params & 0xFF)) - 1;

	/* Quiet: no interrupt, the engine reset and stopped, the display as
	 * the firmware left it (off after reset). */
	wr(g, GPU2D_REG_EN, 0);
	wr(g, GPU2D_REG_PEND, GPU2D_PEND_ALL);
	wr(g, GPU2D_REG_CTRL, GPU2D_CTRL_RESET);
	ret = readl_poll_timeout(g->regs + GPU2D_REG_CTRL, v,
				 !(v & GPU2D_CTRL_RESET), 10, 100000);
	if (ret) {
		dev_err(dev, "the engine's reset did not end\n");
		return ret;
	}

	ret = of_reserved_mem_region_to_resource_byname(dev->of_node, "display", &res);
	if (ret) {
		dev_err(dev, "no \"display\" memory-region\n");
		return ret;
	}
	g->region = res.start;
	g->region_size = resource_size(&res);
	/*
	 * The ring is the region's last page, and the pool the rest. The
	 * pool hands out power-of-two runs of pages, each aligned to its size
	 * from the pool's start; a ring allocated from it first took page 0
	 * and so spoiled the first block of every larger size (README.md,
	 * "Device tree").
	 */
	if (g->region_size <= 2 * PAGE_ALIGN(GPU2D_RING_BYTES)) {
		dev_err(dev, "the \"display\" region is too small\n");
		return -EINVAL;
	}
	g->ring_dma = res.start + g->region_size - PAGE_ALIGN(GPU2D_RING_BYTES);
	ret = dma_declare_coherent_memory(dev, res.start, res.start,
					  g->region_size - PAGE_ALIGN(GPU2D_RING_BYTES));
	if (ret) {
		dev_err(dev, "the display region cannot be the DMA pool: %d\n", ret);
		return ret;
	}
	/* Released after everything allocated from it (devres unwinds in
	 * reverse). */
	ret = devm_add_action_or_reset(dev, gpu2d_release_pool, dev);
	if (ret)
		return ret;
	ret = dma_set_mask_and_coherent(dev, DMA_BIT_MASK(32));
	if (ret)
		return ret;
	gpu2d_place_slots(g, dev);

	/* Mapped as the pool maps its memory (dma_declare_coherent_memory). */
	g->ring = devm_memremap(dev, g->ring_dma, GPU2D_RING_BYTES, MEMREMAP_WC);
	if (IS_ERR(g->ring))
		return PTR_ERR(g->ring);
	memset(g->ring, 0, GPU2D_RING_BYTES);
	wr(g, GPU2D_REG_CMD_BASE, (u32)g->ring_dma);
	wr(g, GPU2D_REG_CMD_SIZE, GPU2D_RING_BYTES);
	g->completed = rd(g, GPU2D_REG_FENCE);
	g->submitted = g->completed;
	g->lost_from = g->lost_to = g->completed;
	wr(g, GPU2D_REG_CTRL, GPU2D_CTRL_RUN);

	irq = platform_get_irq(pdev, 0);
	if (irq < 0)
		return irq;
	ret = devm_request_irq(dev, irq, gpu2d_irq, 0, "gpu2d", g);
	if (ret)
		return ret;
	/* Cancelled before the interrupt is freed (devres unwinds in reverse). */
	ret = devm_delayed_work_autocancel(dev, &g->hang_work, gpu2d_hang_check);
	if (ret)
		return ret;
	gpu2d_set_en(g, GPU2D_PEND_CMD | GPU2D_PEND_FLIP | GPU2D_PEND_ERROR, 0);

	/* KMS: one fixed mode, the size the GPU was built with. */
	ret = drmm_mode_config_init(drm);
	if (ret)
		return ret;
	mode.hdisplay = mode.hsync_start = mode.hsync_end = mode.htotal = size & 0xFFFF;
	mode.vdisplay = mode.vsync_start = mode.vsync_end = mode.vtotal = size >> 16;
	/* The raster's blanking is the GPU's parameters, not readable: the
	 * mode says none, and a clock for 60 frames a second. */
	mode.clock = DIV_ROUND_UP(mode.htotal * mode.vtotal * 60, 1000);
	g->mode = mode;
	/*
	 * Framebuffers may be larger than the screen: the primary pans over
	 * one, and a layer shows a window of a surface (the photo album's are
	 * 768 x 1280 beside a 720-pixel line). 8192 is well inside what the
	 * registers hold (a stride below 64 KiB, Ln_SIZE 32 767 each way).
	 */
	drm->mode_config.min_width = 1;
	drm->mode_config.min_height = 1;
	drm->mode_config.max_width = 8192;
	drm->mode_config.max_height = 8192;
	drm->mode_config.preferred_depth = 16;
	drm->mode_config.funcs = &gpu2d_mode_config_funcs;

	ret = gpu2d_kms_init(g, layers);
	if (ret)
		return ret;
	/* No hardware counter: let the interrupt go as soon as nobody waits. */
	drm->vblank_disable_immediate = true;
	ret = drm_vblank_init(drm, 1);
	if (ret)
		return ret;
	drm_mode_config_reset(drm);

	platform_set_drvdata(pdev, drm);
	ret = drm_dev_register(drm, 0);
	if (ret)
		return ret;
	dev_info(dev, "gpu2d version %u, %ux%u RGB565, decoders 0x%x, ring at 0x%llx, display region 0x%llx+0x%llx, irq %d, %d overlay planes\n",
		 version, mode.hdisplay, mode.vdisplay,
		 rd(g, GPU2D_REG_DEC_PARAMS) & 7, (u64)g->ring_dma,
		 (u64)g->region, (u64)g->region_size, irq, g->nplanes - 1);

	drm_client_setup_with_fourcc(drm, DRM_FORMAT_RGB565);
	return 0;
}

static void gpu2d_remove(struct platform_device *pdev)
{
	struct drm_device *drm = platform_get_drvdata(pdev);

	drm_dev_unplug(drm);
	drm_atomic_helper_shutdown(drm);
}

static void gpu2d_shutdown(struct platform_device *pdev)
{
	drm_atomic_helper_shutdown(platform_get_drvdata(pdev));
}

static const struct of_device_id gpu2d_of_match[] = {
	{ .compatible = "reticle,gpu2d" },
	{ }
};
MODULE_DEVICE_TABLE(of, gpu2d_of_match);

static struct platform_driver gpu2d_platform_driver = {
	.probe = gpu2d_probe,
	.remove = gpu2d_remove,
	.shutdown = gpu2d_shutdown,
	.driver = {
		.name = "gpu2d",
		.of_match_table = gpu2d_of_match,
	},
};
module_platform_driver(gpu2d_platform_driver);

MODULE_DESCRIPTION("DRM driver for Reticle's 2D GPU, gpu2d");
MODULE_LICENSE("Dual MIT/GPL");
