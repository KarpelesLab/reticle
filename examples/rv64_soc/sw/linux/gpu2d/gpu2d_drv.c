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
 * through the simple-display-pipe and GEM DMA helpers. Every buffer
 * object comes from the device tree's "display" reserved region, made
 * the device's coherent DMA pool, so scanout and drawing stay in it. A
 * plane update writes the pending scanout registers and COMMIT; the
 * flip's event is sent from the GPU's FLIP interrupt, raised when the
 * commit is taken at vertical blanking. VSYNC is the vblank interrupt.
 * fbdev emulation gives the console.
 *
 * User programs submit command buffers (gpu2d_drm.h): the driver checks
 * every command and address, copies them into the ring (also in the
 * display region) and follows them with a FENCE of its own; WAIT sleeps
 * on the FENCE interrupt. An ERROR interrupt halts the engine; the next
 * submitter or waiter resets it.
 */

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

#include <drm/clients/drm_client_setup.h>
#include <drm/drm_atomic_helper.h>
#include <drm/drm_connector.h>
#include <drm/drm_drv.h>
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
#include <drm/drm_print.h>
#include <drm/drm_probe_helper.h>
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

/* The ring: 4 KiB, a power of two so that offsets wrap with a mask. */
#define GPU2D_RING_BYTES	4096

struct gpu2d {
	struct drm_device drm;
	struct drm_simple_display_pipe pipe;
	struct drm_connector connector;
	struct drm_display_mode mode;
	void __iomem *regs;

	/* The display region: every buffer object and the ring. */
	phys_addr_t region;
	resource_size_t region_size;
	/* Address bits the GPU drives (PARAMS[7:0]). */
	u64 aw_mask;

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

	/* Set by the interrupt. */
	wait_queue_head_t wq;
	u32 completed;
	bool halted;
	u32 err_status, err_at;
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
	struct drm_crtc *crtc = &g->pipe.crtc;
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
 */

static enum drm_mode_status gpu2d_mode_valid(struct drm_simple_display_pipe *pipe,
					     const struct drm_display_mode *mode)
{
	struct gpu2d *g = to_gpu2d(pipe->crtc.dev);

	if (mode->hdisplay != g->mode.hdisplay || mode->vdisplay != g->mode.vdisplay)
		return MODE_BAD;
	return MODE_OK;
}

static int gpu2d_check(struct drm_simple_display_pipe *pipe,
		       struct drm_plane_state *plane_state,
		       struct drm_crtc_state *crtc_state)
{
	struct drm_framebuffer *fb = plane_state->fb;

	if (!fb)
		return 0;
	/* SCAN_STRIDE is [15:3]: a multiple of 8 below 64 KiB. */
	if (fb->pitches[0] % 8 || fb->pitches[0] > 0xFFF8)
		return -EINVAL;
	return 0;
}

static void gpu2d_enable(struct drm_simple_display_pipe *pipe,
			 struct drm_crtc_state *crtc_state,
			 struct drm_plane_state *plane_state)
{
	/* update() has written ENABLE and COMMIT already (it runs first). */
	drm_crtc_vblank_on(&pipe->crtc);
}

static void gpu2d_disable(struct drm_simple_display_pipe *pipe)
{
	struct gpu2d *g = to_gpu2d(pipe->crtc.dev);

	drm_crtc_vblank_off(&pipe->crtc);
	wr(g, GPU2D_REG_SCAN_CTRL, GPU2D_SCAN_COMMIT);
}

static void gpu2d_update(struct drm_simple_display_pipe *pipe,
			 struct drm_plane_state *old_state)
{
	struct gpu2d *g = to_gpu2d(pipe->crtc.dev);
	struct drm_crtc *crtc = &pipe->crtc;
	struct drm_plane_state *ps = pipe->plane.state;
	struct drm_pending_vblank_event *event;

	spin_lock_irq(&g->drm.event_lock);
	event = crtc->state->event;
	crtc->state->event = NULL;
	if (crtc->state->active && ps->fb) {
		/*
		 * The pending configuration, taken all at once at the next
		 * frame event; the FLIP interrupt then sends the event. Both
		 * under event_lock, so that the interrupt cannot see the
		 * flip before the event is in place.
		 */
		wr(g, GPU2D_REG_SCAN_BASE, (u32)drm_fb_dma_get_gem_addr(ps->fb, ps, 0));
		wr(g, GPU2D_REG_SCAN_STRIDE, ps->fb->pitches[0]);
		wr(g, GPU2D_REG_SCAN_WLO, 0);
		wr(g, GPU2D_REG_SCAN_WHI, 0);
		if (event) {
			WARN_ON(g->event);
			g->event = event;
			event = NULL;
		}
		wr(g, GPU2D_REG_SCAN_CTRL, GPU2D_SCAN_ENABLE | GPU2D_SCAN_COMMIT);
	}
	if (event)
		drm_crtc_send_vblank_event(crtc, event);
	spin_unlock_irq(&g->drm.event_lock);
}

static int gpu2d_enable_vblank(struct drm_simple_display_pipe *pipe)
{
	gpu2d_set_en(to_gpu2d(pipe->crtc.dev), GPU2D_PEND_VSYNC, 0);
	return 0;
}

static void gpu2d_disable_vblank(struct drm_simple_display_pipe *pipe)
{
	gpu2d_set_en(to_gpu2d(pipe->crtc.dev), 0, GPU2D_PEND_VSYNC);
}

static const struct drm_simple_display_pipe_funcs gpu2d_pipe_funcs = {
	.mode_valid = gpu2d_mode_valid,
	.check = gpu2d_check,
	.enable = gpu2d_enable,
	.disable = gpu2d_disable,
	.update = gpu2d_update,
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
 */
static int gpu2d_validate(struct gpu2d *g, const u64 *c, u32 n)
{
	u32 i = 0, len;

	while (i < n) {
		u64 w0 = c[i];

		switch (w0 & 0xFF) {
		case GPU2D_OP_NOP:
		case GPU2D_OP_WAIT_VSYNC:
		case GPU2D_OP_DEC_WAIT:
		case GPU2D_OP_DEC_RELEASE:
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
		case GPU2D_OP_YUV_BLIT:
			len = (w0 & GPU2D_W0_FX) ? 5 : 3;
			break;
		case GPU2D_OP_DEC_START:
			len = 2;
			if (i + len <= n) {
				u64 at = (w0 >> 32) & g->aw_mask;

				if (!gpu2d_range_ok(g, at, at + (c[i + 1] & 0xFFFFFFFF)))
					return -EINVAL;
			}
			break;
		default:
			/* FENCE and FLIP are the driver's; the rest unknown. */
			return -EINVAL;
		}
		if (len > n - i)
			return -EINVAL;
		i += len;
	}
	return 0;
}

static u32 gpu2d_space(struct gpu2d *g)
{
	u32 head = rd(g, GPU2D_REG_CMD_HEAD) & 0xFFF8;

	return (head - g->tail - 8) & (GPU2D_RING_BYTES - 1);
}

/*
 * After an ERROR: reset the engine (and the decoders, which RESET
 * resets with it), drop what was queued after the fault, start again
 * at offset 0. Under ring_lock.
 */
static void gpu2d_recover(struct gpu2d *g)
{
	u32 v;
	int ret;

	if (!READ_ONCE(g->halted))
		return;
	drm_warn(&g->drm, "engine halted: error %u at ring offset 0x%x; resetting\n",
		 (g->err_status >> 8) & 7, g->err_at & 0xFFF8);
	wr(g, GPU2D_REG_CTRL, GPU2D_CTRL_RESET | GPU2D_CTRL_RUN);
	ret = readl_poll_timeout(g->regs + GPU2D_REG_CTRL, v,
				 !(v & GPU2D_CTRL_RESET), 10, 100000);
	if (ret)
		drm_err(&g->drm, "the engine's reset did not end\n");
	g->tail = 0;
	g->lost_from = READ_ONCE(g->completed);
	g->lost_to = g->submitted;
	WRITE_ONCE(g->completed, g->submitted);
	WRITE_ONCE(g->halted, false);
	wake_up_all(&g->wq);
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

static const struct drm_ioctl_desc gpu2d_ioctls[] = {
	DRM_IOCTL_DEF_DRV(GPU2D_SUBMIT, gpu2d_submit_ioctl, 0),
	DRM_IOCTL_DEF_DRV(GPU2D_WAIT, gpu2d_wait_ioctl, 0),
	DRM_IOCTL_DEF_DRV(GPU2D_GEM_INFO, gpu2d_gem_info_ioctl, 0),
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
	static const char *const name[3] = { "jpeg", "mpeg2", "h264" };
	u32 decp = rd(g, GPU2D_REG_DEC_PARAMS);
	u64 slot = (u64)((rd(g, GPU2D_REG_DEC_LAYOUT) >> 16) & 0x1FFF) * 4096;
	struct resource res;
	u64 need;
	int d;

	for (d = 0; d < 3; d++) {
		if (!(decp & BIT(d)))
			continue;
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
	ret = dma_declare_coherent_memory(dev, res.start, res.start, resource_size(&res));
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

	g->ring = dmam_alloc_coherent(dev, GPU2D_RING_BYTES, &g->ring_dma, GFP_KERNEL);
	if (!g->ring)
		return -ENOMEM;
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
	drm->mode_config.min_width = drm->mode_config.max_width = mode.hdisplay;
	drm->mode_config.min_height = drm->mode_config.max_height = mode.vdisplay;
	drm->mode_config.preferred_depth = 16;
	drm->mode_config.funcs = &gpu2d_mode_config_funcs;

	drm_connector_helper_add(&g->connector, &gpu2d_connector_helper_funcs);
	ret = drm_connector_init(drm, &g->connector, &gpu2d_connector_funcs,
				 DRM_MODE_CONNECTOR_VIRTUAL);
	if (ret)
		return ret;
	ret = drm_simple_display_pipe_init(drm, &g->pipe, &gpu2d_pipe_funcs,
					   gpu2d_formats, ARRAY_SIZE(gpu2d_formats),
					   NULL, &g->connector);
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
	dev_info(dev, "gpu2d version %u, %ux%u RGB565, decoders 0x%x, ring at 0x%llx, display region 0x%llx+0x%llx, irq %d\n",
		 version, mode.hdisplay, mode.vdisplay,
		 rd(g, GPU2D_REG_DEC_PARAMS) & 7, (u64)g->ring_dma,
		 (u64)g->region, (u64)g->region_size, irq);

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
