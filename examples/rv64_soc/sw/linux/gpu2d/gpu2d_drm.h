/* SPDX-License-Identifier: (GPL-2.0-only WITH Linux-syscall-note) OR MIT */
/*
 * gpu2d_drm.h -- the user-space interface of the gpu2d DRM driver
 * (gpu2d_drv.c beside it). README.md in this directory describes it;
 * ip/video/gpu2d/README.md is the GPU itself.
 *
 * Four ioctls on the DRM device, besides the generic KMS and dumb-buffer
 * ones:
 *
 *   SUBMIT    copy a buffer of gpu2d commands into the GPU's ring, after
 *             checking it, and return the fence the driver put after it
 *   WAIT      wait until the GPU has reached a fence
 *   GEM_INFO  the GPU address of a buffer object, for SET_DST, SET_SRC,
 *             SET_SRC2 and DEC_START
 *   GET_PARAM what the GPU was built with: its version, its decoders and
 *             the largest picture each decoder's slots hold
 *
 * Dual-licensed so that a program of any licence may include it, as the
 * kernel's own uapi headers are.
 */
#ifndef GPU2D_DRM_H
#define GPU2D_DRM_H

#include <drm/drm.h>

#if defined(__cplusplus)
extern "C" {
#endif

#define DRM_GPU2D_SUBMIT	0x00
#define DRM_GPU2D_WAIT		0x01
#define DRM_GPU2D_GEM_INFO	0x02
#define DRM_GPU2D_GET_PARAM	0x03

/*
 * commands: a user pointer to `size` bytes of commands, doublewords in
 * the GPU's order (little-endian), whole commands only. size is a
 * multiple of 8, from 8 to GPU2D_SUBMIT_MAX.
 *
 * Refused (EINVAL) unless every command is one the driver lets through
 * and every address in it is inside the display region and off the ring:
 * see README.md, "What a submission may do". FENCE and FLIP are the
 * driver's: flips go through KMS.
 *
 * The decoder commands (DEC_START, DEC_WAIT, YUV_BLIT, DEC_RELEASE) name
 * a decoder GPU2D_PARAM_DECODERS says is set up. Within one submission:
 * DEC_START is a whole stream (LAST set) in the display region; a
 * DEC_WAIT follows a DEC_START of its decoder; YUV_BLIT and DEC_RELEASE
 * name the current picture, never a slot; and every DEC_WAIT is given
 * back by a DEC_RELEASE before the next DEC_WAIT of its decoder and
 * before the end. So: DEC_START, then for each picture DEC_WAIT,
 * YUV_BLITs, DEC_RELEASE.
 *
 * fence (out): the value of the FENCE the driver queued after the
 * commands. Fences count up from 1 and wrap at 2^32.
 */
#define GPU2D_SUBMIT_MAX	4080

struct drm_gpu2d_submit {
	__u64 commands;
	__u32 size;
	__u32 flags;	/* 0 */
	__u32 fence;	/* out */
	__u32 pad;	/* 0 */
};

/*
 * Waits until the GPU has reached `fence` (0 if it has, or at once with
 * timeout_ns 0), up to timeout_ns nanoseconds (ETIME), interruptibly
 * (EINTR). EIO: the engine halted on an error before reaching it (a
 * decoder refusing its stream is one), or the driver's watchdog found it
 * stuck, and the commands queued after were dropped (the driver reset
 * the engine and the decoders).
 */
struct drm_gpu2d_wait {
	__u32 fence;
	__u32 flags;	/* 0 */
	__s64 timeout_ns;
};

/*
 * handle: a GEM handle of this file (a dumb buffer, say). address (out):
 * where the GPU sees its first byte; size (out): its size in bytes.
 */
struct drm_gpu2d_gem_info {
	__u32 handle;
	__u32 pad;	/* 0 */
	__u64 address;	/* out */
	__u64 size;	/* out */
};

/*
 * param: one of GPU2D_PARAM_*; value (out). EINVAL for another.
 *
 *   VERSION       the GPU's interface version (its VERSION register)
 *   DEC_PARAMS    its DEC_PARAMS register: [2:0] the decoders built
 *                 (JPEG, MPEG-2, H.264), [12:8], [20:16], [28:24] their
 *                 slots
 *   DECODERS      bit d: decoder d is built and the driver placed its
 *                 slots, so that SUBMIT may name it
 *   LAYOUT_*      that decoder's frame layout ([6:0] tiles across, [14:8]
 *                 down, 32 pixels each, [28:16] its rows): a picture
 *                 wider or taller than the tiles hold is refused by the
 *                 decoder. 0 for a decoder not built
 */
struct drm_gpu2d_get_param {
	__u32 param;
	__u32 pad;	/* 0 */
	__u64 value;	/* out */
};

#define GPU2D_PARAM_VERSION		0
#define GPU2D_PARAM_DEC_PARAMS		1
#define GPU2D_PARAM_DECODERS		2
#define GPU2D_PARAM_LAYOUT_JPEG		3
#define GPU2D_PARAM_LAYOUT_MPEG2	4
#define GPU2D_PARAM_LAYOUT_H264		5

#define DRM_IOCTL_GPU2D_SUBMIT \
	DRM_IOWR(DRM_COMMAND_BASE + DRM_GPU2D_SUBMIT, struct drm_gpu2d_submit)
#define DRM_IOCTL_GPU2D_WAIT \
	DRM_IOW(DRM_COMMAND_BASE + DRM_GPU2D_WAIT, struct drm_gpu2d_wait)
#define DRM_IOCTL_GPU2D_GEM_INFO \
	DRM_IOWR(DRM_COMMAND_BASE + DRM_GPU2D_GEM_INFO, struct drm_gpu2d_gem_info)
#define DRM_IOCTL_GPU2D_GET_PARAM \
	DRM_IOWR(DRM_COMMAND_BASE + DRM_GPU2D_GET_PARAM, struct drm_gpu2d_get_param)

#if defined(__cplusplus)
}
#endif

#endif
