# A Linux driver for `gpu2d`

A DRM driver for the 2D GPU [`gpu2d`](../../../../../ip/video/gpu2d/README.md)
as [`examples/rv64_soc`](../../../README.md) builds it, kept here as
source and built into the kernel by `tools/rv64_soc_build.sh linux-gpu2d`.
Nothing of the kernel is committed.

**Licence.** `gpu2d_drv.c`, `Kconfig` and `Makefile` are
**`GPL-2.0-only OR MIT`** (`MODULE_LICENSE("Dual MIT/GPL")`): the kernel
needs GPL-compatible terms for the DRM helpers it exports to GPL modules
only, and the MIT alternative keeps them under the repository's own
licence. Each says so in its SPDX line. `gpu2d_drm.h`, the user-space
interface, is `(GPL-2.0-only WITH Linux-syscall-note) OR MIT`, as the
kernel's own uapi headers are, so that a program of any licence can
include it. `gpu2d_test.c` (a user program) and this README are MIT, like
the rest of the repository. Nothing here is in the published crate
(`/examples` is excluded from it in `Cargo.toml`).

| file | |
|---|---|
| `gpu2d_drv.c` | the driver |
| `gpu2d_drm.h` | its ioctls |
| `Kconfig`, `Makefile` | copied into the kernel tree as `drivers/gpu/drm/reticle-gpu2d/` |
| `gpu2d.config` | the configuration fragment, over `sw/linux.config` |
| `gpu2d_test.c` | `/init` of that kernel: the program the simulation test runs |
| [`../album/album.c`](../album/album.c) | the photo album as a user program: `/init` of the kernel `linux-album` builds (*The album under Linux*, below) |

## What it is

**DRM, with the atomic and GEM DMA helpers**: one CRTC, one virtual
encoder and connector, a primary plane and two overlay planes, and fbdev
emulation for the console. The first version used the simple display
pipe, the shape the small fixed-panel drivers in `drivers/gpu/drm/tiny/`
have (`arcpgu.c` was the model); the pipe has one plane, so the overlays
(*The planes*, below) took a CRTC of its own, with every register written
at the CRTC's flush. A plain fbdev driver was the fallback if DRM cost too
much in simulation; it did not need to be taken (*What was tested*).

- **One mode, fixed**: the size `SIZE` reads, 720 x 1280 on the target
  board's build and 64 x 48 in the simulations, RGB565 only, on a
  virtual connector. The raster's blanking is the GPU's parameters and
  cannot be read, so the mode says none, with a clock for 60 frames a
  second; nothing uses those figures.
- **Every buffer comes from the device tree's `display` region.** The
  driver makes that reserved region, all but its last page, the device's
  coherent DMA pool (`dma_declare_coherent_memory`), so dumb buffers and
  the fbdev console's buffer are in it; the last page is the command
  ring, mapped apart (`devm_memremap`). The GPU never touches memory the
  kernel owns. The tree needs no change for this: the region
  stays `no-map`, without a `compatible`. The decoders' slots go at the
  start of the regions named `jpeg`, `mpeg2` (and `h264` for a build with
  it), as `sw/gpu_demo.c` places them; a decoder without its region is
  left unset with a warning.
- **A commit is a COMMIT.** The CRTC's flush, after every plane's check
  has passed, writes the whole configuration — `SCAN_BASE` and
  `SCAN_STRIDE`, or the layers' registers — and then `SCAN_CTRL` =
  ENABLE (| LAYERS) | COMMIT; the GPU takes all of it at the next frame
  event and raises PEND.FLIP, whose interrupt sends the commit's event.
  Disabling the CRTC commits ENABLE = 0. The event and the COMMIT are
  written under the DRM event lock, so the interrupt never sees a flip
  before its event is in place.
- **Vblank** is PEND.VSYNC, enabled only while DRM wants it
  (`vblank_disable_immediate`: the GPU's `FRAMES` is not used as a
  hardware counter, so the count is the interrupts', and frames with the
  interrupt off are not counted).
- **fbdev emulation** (`drm_client_setup_with_fourcc(RGB565)`) and the
  framebuffer console. The console's text goes to `tty1` on the
  display; the kernel's messages stay on the serial console, which the
  device tree's `bootargs` name.

Not supported: the scanout's wrap registers (`SCAN_WLO`, `SCAN_WHI`),
the layers' background colour other than black, any format but RGB565,
the `UNDERRUN`, `PIC` and `DECERR` interrupts, runtime power management,
and removing the device (written, not exercised).

### The planes

gpu2d's display layers (its README, *Display layers*) are two windows
onto RGB565 surfaces, each at a 16.16 origin with 1.16 steps, bilinear
or nearest, with an alpha, layer 1 over layer 0 over a background, all
pending and taken at a frame event. The driver shows them as planes,
fixed bottom to top by an immutable `zpos`:

| plane | `zpos` | properties | |
|---|---|---|---|
| primary | 0 | the standard ones | no scaling, covers the CRTC (it may pan over a larger framebuffer), opaque |
| overlay | 1 | and `alpha`, `SCALING_FILTER` (`Default` bilinear, `Nearest Neighbor`) | a source rectangle (16.16) scaled to a CRTC rectangle anywhere, partly off the screen or not |
| overlay | 2 | the same | |

The overlays exist only when the GPU has layers: interface version 4 or
later and `SCAN_CTRL[2]` holding a one when written (the probe writes it
pending, without COMMIT, and clears it; a build without layers reads 0).
The probe line ends `2 overlay planes` or `0 overlay planes`.

**What the GPU shows.** With the primary the only visible plane, the
scanout, as before: nothing changes for a client that never touches an
overlay. Otherwise the layer mode: the visible planes, from the bottom,
are layer 0 and layer 1, over black. The primary as a layer is at 1:1,
alpha 255, nearest — the scanout's pixels exactly (gpu2d's README, *At
1:1, the old scanout exactly*). **A third visible plane is refused**
(`EINVAL`): the GPU composes two.

**How a plane becomes a layer**, for each axis (`gpu2d_axis`):

- the step is `src_w / crtc_w` in 16.16, rounded down, and must be from
  1 to `0x1FFFF` (below 2: zoom from just over 0.5x up, the layers'
  limit; DRM's `max_scale`);
- the window `Ln_BASE`, `Ln_SIZE` starts at the source's first whole
  pixel — across, rounded down to a doubleword of the surface, four
  pixels, since `Ln_BASE` must be doubleword aligned — and ends at the
  first whole pixel at or past its end (at most 32 767 each way);
- the origin `Ln_X`, `Ln_Y` is the source's offset in that window less
  `crtc_x` (`crtc_y`) steps, so output pixel `crtc_x` samples the
  source's first pixel as DRM defines it.

A layer covers the output pixels whose sample falls inside its window,
not the CRTC rectangle as such. Where an edge of the CRTC rectangle is
off the screen, that does not matter. Where it is on the screen, the
window must end exactly there: **the driver works out the samples of
the pixels on both sides of every on-screen edge, as the GPU does, and
refuses a commit (`EINVAL`) in which they would differ from the CRTC
rectangle.** In practice: a source edge on the screen at a whole pixel
(and the left one on a column that is a multiple of four of the
framebuffer). The step's rounding down can also put the pixel past a
right or bottom edge inside the window once half a step, in 1/65 536
of a pixel, is less than the rectangle's width in pixels: such a commit
may be refused from a zoom of about 45x on a 720-pixel-wide rectangle
(*arithmetic, not run*). A source rectangle covering the screen, as a
photo panned and zoomed is, has no edge on it and takes any 16.16
position.

So the photo album's configurations (a photograph at a sub-pixel origin
and a zoom, a second one crossfading over it by its alpha, the two
scrolling across) are commits of one or two overlays with the primary
off: [`../album/album.c`](../album/album.c) does exactly that, and the
simulation ran it (*The album under Linux*). Framebuffers may be up to
8192 x 8192: a photograph's surface on the board is up to 768 pixels
wide beside the panel's 720.

## The interface (`gpu2d_drm.h`)

Besides the generic KMS and dumb-buffer ioctls, four of its own on the
card node, open to whoever may open it:

| ioctl | in | out | |
|---|---|---|---|
| `DRM_IOCTL_GPU2D_GEM_INFO` | `handle` | `address`, `size` | where the GPU sees a buffer object: what a program puts in SET_DST, SET_SRC, SET_SRC2 and DEC_START |
| `DRM_IOCTL_GPU2D_SUBMIT` | `commands` (a pointer), `size` (bytes, a multiple of 8, 8 to 4 080) | `fence` | checks the commands, copies them into the ring, queues a FENCE of the driver's after them, moves `CMD_TAIL`; waits (interruptibly) for room in the ring if it is full |
| `DRM_IOCTL_GPU2D_WAIT` | `fence`, `timeout_ns` | | 0 when the GPU has reached it; `ETIME` on the timeout; `EIO` if the engine halted on an error before reaching it (a decoder refusing its stream is one), or the watchdog found the ring stuck |
| `DRM_IOCTL_GPU2D_GET_PARAM` | `param` | `value` | the GPU's interface version; `DEC_PARAMS`; the decoders the driver set up (which a submission may name); a decoder's frame layout, so that a program can choose JPEG's scale for the slots (`album.c` does) |

Commands are gpu2d's, doublewords as its README lays them out. Fences
count from 1 and wrap at 2^32.

### What a submission may do

The commands carry physical addresses, so the driver checks every one
before it reaches the ring (a copy is checked, so the program cannot
change it after): whole commands only; FILL, COPY, SCALE, BLEND,
YUV_BLIT (with or without FX), NOP, WAIT_VSYNC and the four decoder
commands are let through; **FENCE and FLIP are refused** (`EINVAL`):
fences are the driver's, and flips go through KMS, which would otherwise
not know what is on the screen. Every surface (SET_DST, SET_SRC,
SET_SRC2: from its base to `base + stride (height - 1) + 2 width`) must
lie inside the display region and off the ring. The GPU clips its
drawing to the surfaces (its README, *Clipping*), and the surfaces it
holds between submissions were all checked, so it reads and writes
nothing else.

**The decoder commands** (DEC_START, DEC_WAIT, YUV_BLIT, DEC_RELEASE,
opcodes `0x10` to `0x13`) are checked, within each submission, against
these rules (`gpu2d_validate`); a submission breaking any is refused
whole, `EINVAL`:

| rule | what it keeps from happening |
|---|---|
| the decoder named is built **and its slots were placed** by the driver (`GET_PARAM` `DECODERS`) | a decoder writing its pictures from a frame base nobody set (0 after reset: the boot ROM's addresses), and error 4 |
| DEC_START has **LAST** set and a length of at least one byte | a stream left open, whose DEC_WAIT would wait for more bytes until a RESET |
| the **doublewords** DEC_START's DMA reads — every one holding a byte of `[at, at + length)`, whole (`gpu2d_dec.v` reads a doubleword a request, all eight lanes: *read in the RTL*) — lie in the display region and off the ring | the decoder reading memory the client may not: the kernel's, another device's, the ring |
| a DEC_WAIT comes after a DEC_START of its decoder **in the same submission** | a DEC_WAIT on a decoder with no stream, which the GPU's README says waits until a RESET |
| YUV_BLIT and DEC_RELEASE have **SLOT clear**: they name the current picture, never a slot | a client blitting or giving back a slot it did not take; the slots stay the driver's |
| YUV_BLIT and DEC_RELEASE come between a DEC_WAIT and its DEC_RELEASE; **every DEC_WAIT is released** before the next DEC_WAIT of its decoder and before the submission ends | a slot held from one submission to the next, so no client sees another's picture as "the current one" through a slot left held |

So the shape a client uses is *DEC_START, then for each picture DEC_WAIT,
YUV_BLITs, DEC_RELEASE*, all in one submission; YUV_BLIT's destination
is the checked SET_DST. The frame bases (`FB_JPEG`, `FB_MPEG2`,
`FB_H264`) are the driver's, written at probe, and no command can move
them; the slot regions are outside the display region, so no surface
can name them either.

**What the decoder rules do not do**, said plainly:

- **They do not keep one client's decode from another's.** Every
  client shares the one decoder of each kind. A stream with more
  pictures than its submission takes (a Motion JPEG, an MPEG-2 sequence)
  leaves the rest in the decoder, and the next client's DEC_WAIT takes
  them as its own. Nothing a client sees is outside the display region,
  which every client may name anyway (below), but it may be the wrong
  picture.
- **They make video across submissions impossible**: a player that
  wants one submission a picture, flipping through KMS between them,
  cannot DEC_WAIT on a stream an earlier submission started. Doing that
  safely needs a decoder owned by one client from its DEC_START to its
  stream's end, which the driver does not track.
- **They do not stop a decoder hanging.** A decoder can stop taking a
  stream for reasons no static check sees — its slots full of pictures
  the stream's own submission never took, so the next DEC_START waits
  for bytes it will never take. **The watchdog** catches that: while a
  fence is outstanding it looks at `CMD_HEAD` and `FENCE` every 2 s
  (`GPU2D_HANG_MS`, the module parameter `hang_ms`'s default), and when
  neither has moved between two looks it
  halts the ring as an ERROR would; the next submitter or waiter resets
  the GPU, and the fences lost get `EIO` (the driver says
  `engine stuck at ring offset ... for 4000 ms`). The cost is that a
  single command running longer than 2 to 4 s is taken for a hang: on
  the board's 100 MHz a 4 000 x 3 000 JPEG is about 3.6 MB of stream,
  well inside that if `jpeg_dec` takes a byte in a few clocks (*an
  assumption, not measured at that size*). **Run** (2026-12-11, *The
  runs*, fourth): a hang takes 20 to 40 million clocks of the simulation
  to find at 2 s, so `tools/rv64_soc_build.sh` boots the `linux-gpu2d`
  kernel with `gpu2d_drv.hang_ms=100`, and `gpu2d_test.c` makes exactly
  the hang above, within the rules: one submission starts an
  eight-picture Motion JPEG stream (`/hang.jpg`, the corpus's 48 x 32
  `ff420_48x32_annexk.jpg`, eight times) and takes one picture; the
  decoder fills the simulation's three slots with the next three and
  stops taking the stream; the next submission's DEC_START waits for the
  rest of it for ever. The driver said `engine stuck at ring offset 0x60
  for 200 ms; resetting`, WAIT said `EIO` 171 ms (1.7 million clocks)
  after the hung submission, and a decode of one picture after the reset
  reached its fence. The default stays 2 s; the album's kernel keeps it.
  *Before: "Written, not run ... and no test makes one."*
- **A stream the decoder refuses** (a picture larger than the slots, a
  progressive JPEG, a corrupt one) halts the engine at the DEC_WAIT with
  error 5, and recovers exactly as every engine error does: the driver
  names the decoder and its status byte (`DEC_ERR`) in its line, resets
  the engine and every decoder (`CTRL` RESET), drops what was queued
  after, and WAIT says `EIO`. **Run**: *The album under Linux*.

What the checks as a whole do not do: keep one client's buffers from
another's (every buffer is in the one region, and any client may name
any address in it), nor stop a client's own stream changing under its
decoder (it can only make its own decode refused). A client that halts
the engine (a SCALE source outside its surface, a refused stream)
costs every client what was queued after it: on the next submission or
wait the driver resets the engine and the decoders, drops what was
queued, and waiters for those fences get `EIO`. That path is
exercised: *What was tested*, *The engine error*, and the album's
refused stream.

*What this section said before*, when the decoder commands were let
through on the bitstream's range alone: "nor stop a decoder's bitstream
fetch reading up to a chunk past the stream's end". The DMA reads
exactly the doublewords that cover the stream (read in `gpu2d_dec.v`:
`f_take` is at most what is left of the chunk), so the read past the end
is at most the rest of the last doubleword, which the check now covers;
"a chunk past" was not right.

## What was tested

**In simulation only.** Nothing here has run on a board, nor on any GPU
but `rv64_soc_sim`'s, whose raster is 64 x 48 and whose memory answers
at once.

`tests/rv64_soc_linux_gpu.rs`:

| test | needs | what it shows |
|---|---|---|
| `the_driver_uses_the_registers_and_opcodes_the_gpu_documents` | — | every `GPU2D_REG_*` offset and `GPU2D_OP_*` opcode the driver defines is the one in gpu2d's README tables, every opcode the README lists has a define, and the `ID` is `GP2D`. It would catch an offset or opcode copied wrong; not a field within a register used wrongly. The layer registers are written through `GPU2D_LAYER_REG(n, off)`, which it does not read (only `GPU2D_REG_LAYER_BG`): the simulation run below is what checks them |
| `the_frame_check_refuses_what_it_should` | — | the frame check below on made-up frames, A, B, C and D: a torn frame between A and B, D never shown, A never shown, no console text before A, B before A, C skipped, and D before C are each refused; and the four pictures all differ |
| `the_driver_and_its_test_program_compile` | the `linux-gpu2d` build, `make`, clang | the driver as it is now compiles in that kernel tree with `W=1 KCFLAGS=-Werror`, and `gpu2d_test.c` against the kernel's installed uapi headers with `-Wall -Wextra -Werror`. Skips without the build |
| `linux_shows_and_draws_through_the_gpu` (`#[ignore]`) | `tools/rv64_soc_build.sh linux-gpu2d` | below |
| `the_album_frame_check_refuses_what_it_should`, `the_album_script_stays_inside_its_pictures` | — | *The album under Linux*, below |
| `linux_shows_the_photo_album` (`#[ignore]`) | `tools/rv64_soc_build.sh linux-album` | *The album under Linux*, below |

The last boots OpenSBI and the kernel with the driver on `rv64_soc_sim` —
the GPU, its decoders and display in the simulation from reset, which
the other Linux test leaves out — and runs `gpu2d_test.c` as `/init`.
It requires, on the console decoded from `uart_tx`: the driver's probe
line (with `2 overlay planes`), DRM's `Initialized gpu2d 1.0.0 ... on
minor 0`, the fbdev console's `fb0: gpu2ddrmfb frame buffer device`,
the driver's `engine halted: error 3 at ring offset 0xd8; resetting`,
the watchdog's `engine stuck at ring offset ... for 200 ms; resetting`
and the command line that gives it 100 ms, no other engine error, no
kernel warning, and the program's lines in order, which means:
`/dev/tty1` written; the card named `gpu2d 1.0`; one CRTC, one
connector, one mode, 64 x 48; two dumb buffers made, framebuffers of
them, their GPU addresses; one submission drawing both pictures, its
fence 1 reached through the FENCE interrupt; the two bad submissions
refused; **the engine error** (below); **the hang**, its WAIT `EIO`
and a decode after it (*What a submission may do*); SETCRTC to A returned; a page
flip to B whose event came back; **the planes** found, C and D committed
with their events, and the two configurations the GPU cannot show
refused. The ring and both buffers must lie in the display region the
driver reports, which must be the tree's `gpu-display`. And on the pixel
stream decoded from the `vid_*` pins at every clock: a frame before A
that is console text (black and one other colour, more of it than a
cursor), then A, B, C and D, each whole for at least a frame, D to the
end, nothing else between. A and B are rendered again from the
program's script by the GPU's reference renderer (`tests/rv64_soc/gpu.rs`,
included unchanged), B with the diagonal the CPU wrote through the
mapping and the FILL made after the reset; C and D by the reference's
`Layers`, from layer registers the test works out by hand from the
planes' rectangles (its comments show the arithmetic), not from the
driver's code.

**The engine error.** The driver's check does not look at SCALE's
source rectangle, which the GPU checks itself (its README, *Errors*: error 3,
the source rectangle not inside the source surface). So the program
submits, through the ordinary SUBMIT, SET_SRC (A), SET_DST (B), a SCALE
from `(60, 0)` 8 x 8 of the 64 x 48 A, and a FILL of all B in `0xF81F`
after it; no debug path was needed. WAIT on that submission's fence
must say `EIO`; WAIT on the fence before it, with no timeout, must say
it was reached; and a FILL into B submitted after it must run and its
fence be reached. The pixel check then holds B to the picture without
the dropped FILL and with the later one.

**C and D**, the planes (`planes()` in `gpu2d_test.c`):

| | layer 0 | layer 1 |
|---|---|---|
| C | the primary, B at 1:1 | overlay 1: A's 32 x 24 from (0, 0) to 48 x 36 at (10, 6) — 1.5x — bilinear, alpha `0xC0` |
| D | overlay 1: B at 1:1, alpha `0x80` over black (the primary off) | overlay 2: A from (2.5, 1.25), 32.5 x 24, to 48 x 36 at (-6, 20) — partly off the left and the bottom — nearest, opaque |

and refused, with `DRM_MODE_ATOMIC_TEST_ONLY`: a third plane visible
over C, and C's overlay with its source moved to x = 1.0 (a left edge on
the screen not on a doubleword of the surface).

### The runs

**First run, 10 December 2026: passed**, with the program as it was
then (no engine error, no planes) and the driver on the simple display
pipe; release build, the device tree with the board's 32 MiB and the
GPU's three regions, OpenSBI's tree at `0x80F0_0000`, load average 17 to
20; on `master` at `f0a62ac9`, before the gpu2d timing stages of
`354e5d03` to `da94f079`. **30 790 636 clocks and 21 784 038
instructions** from reset to three frames after `done`, in 3 578 s:
8 600 clocks a second; A for 10 frames, then B for 14, each equal to the
reference's picture in every pixel; 12 distinct frames; `VmHWM` 77 MB.

**Second run, the same day: passed**, the same program and driver on
`master` at `a973eaa9`, after those timing stages, with every firmware
rebuilt (`all` and `linux-gpu2d`). The same 30 790 636 clocks, 21 786 497
instructions, in 3 610 s (8 530 clocks a second); A for 10 frames, B
for 14, the same 12 distinct frames.

**Third run, the same day: passed**, with the engine error and the
planes, the driver on its own CRTC and planes, rebased onto gpu2d's
interface version 5 (`master` at `9f47fcfb`: a frame layout per decoder,
the tree's MPEG-2 region at `0x8135_8000`). The kernel's lines and the
program's, decoded from `uart_tx`:

```text
OF: reserved mem: 0x0000000081358000..0x00000000815dffff (2592 KiB) nomap non-reusable gpu-mpeg2@81358000
OF: reserved mem: 0x00000000815e0000..0x00000000818affff (2880 KiB) nomap non-reusable gpu-jpeg@815e0000
OF: reserved mem: 0x00000000818b0000..0x0000000081ffffff (7488 KiB) nomap non-reusable gpu-display@818b0000
Memory: 14104K/32768K available (1935K kernel code, 633K rwdata, 679K rodata, 249K init, 243K bss, 17708K reserved, 0K cma-reserved)
gpu2d 10020000.gpu: gpu2d version 5, 64x48 RGB565, decoders 0x3, ring at 0x818b0000, display region 0x818b0000+0x750000, irq 2, 2 overlay planes
gpu2d 10020000.gpu: [drm] fb0: gpu2ddrmfb frame buffer device
gpu2d-test: wrote to tty1
gpu2d-test: card0 is gpu2d 1.0
gpu2d-test: mode 64x48, crtc 48, connector 50
gpu2d-test: buffers at 0x818b4000 and 0x818b6000, pitch 128
gpu2d-test: fence 1 reached
gpu2d-test: bad submissions refused
gpu2d-test: fence 2 lost to an engine error (EIO), fence 1 still reached, fence 3 reached after the resetgpu2d 10020000.gpu: [drm] engine halted: error 3 at ring offset 0xd8; resetting
gpu2d-test: showing A
gpu2d-test: flipped to B, event sequence 11
gpu2d-test: planes 35 (primary), 38 and 43 (overlays, zpos 1 and 2)
gpu2d-test: showing C, event sequence 15
gpu2d-test: three planes and an unaligned window refused
gpu2d-test: showing D, event sequence 20
gpu2d-test: done
```

(the driver's line about the error landed inside the program's on the
shared serial line; the test finds its lines anywhere in a line since)
and the pixel stream: 14 distinct frames — the console's frame before A
with 166 pixels of `0xAD55` — then **A for 12 frames, B for 395, C for
31, D for 12, each equal to the reference in every pixel**, nothing
between. No kernel warning, no framing error. **33 919 305 clocks and
23 616 905 instructions** in 4 166 s, 8 140 clocks a second; `VmRSS`
74 MB. B stays up for 395 frames because the program finds each of
fourteen properties of each plane by name, reading every property's
name each time: some 40 OBJ_GETPROPERTIES and several hundred
GETPROPERTY ioctls, on a core that runs about 4 500 instructions in a
frame of 6 384 clocks (*inferred from the program and the counts, not
profiled*).

The ring was the pool's first allocation (`0x818b0000`, printed) and
the two dumb buffers are 8 KiB apart (6 KiB each, rounded to the pool's
power of two, printed); of the 12 KiB between the ring's page and A,
the fbdev console's buffer is presumably the aligned 8 KiB at
`0x818b2000` (*inferred, not printed*). The 12 600 clocks a second
without the GPU is quoted from `examples/rv64_soc/README.md`, not
measured beside these runs. The kernel with DRM, the driver and the
framebuffer console was 3 573 760 bytes against 3 122 176 without, at
the first run: the fallback to plain fbdev was not needed for the
simulation's budget.

**Fourth run, 11 December 2026: passed**, on `master` at `5d890683`
with this branch's changes: the ring in the display region's last page
(`ring at 0x81fff000`, the region `0x818b0000+0x750000`), which no run
had shown since it moved; the device tree's `random.trust_cpu=off`; and
the watchdog's hang above. Kernel command line
`earlycon=sbi console=ttyS0,115200 random.trust_cpu=off gpu2d_drv.hang_ms=100`;
buffers at `0x818b2000` and `0x818b4000` (A now at the pool's second 8
KiB, the ring no longer first in it); the engine error at ring offset
`0xd8` as before; then

```text
gpu2d-test: fence 4 left 7 pictures in the decoder, fence 5 hung (EIO after 171 ms), fence 6 decoded after the reset
gpu2d 10020000.gpu: [drm] engine stuck at ring offset 0x60 for 200 ms; resetting
```

(the hung submission starts at `0x50`, its DEC_START two doublewords:
the engine had taken it and was waiting, *inferred from the offsets*),
and A, B, C and D as before: the console's frame, then **A for 12
frames, B for 406, C for 32, D for 12, each equal to the reference in
every pixel**, 16 distinct frames. **37 529 914 clocks and 24 445 428
instructions** in 4 466 s (8 400 clocks a second, a load average of 5
to 7); `VmHWM` 80 MB; `Memory: 14088K/32768K available`. 3.6 million
clocks more than the third run: the hang's 1.7 million and the decodes
around it, and B up 11 frames (*not broken down further*).

What it would not catch: anything at the board's size or memory speed
(an underrun, a mode at 720 x 1280, the pool's power-of-two allocations
at 1.8 MB a framebuffer, two layers' traffic); the decoders' pictures
through the driver (the album's test checks those; the hang's decodes
are not looked at, only that their fences were reached); an engine
error other than SCALE's error 3 and the watchdog's hang; a hang the
watchdog finds at its 2 s default (100 ms here: the same code, another
interval); two
clients; FILL with the GPU's own scheduling under load; the fbdev
console's glyphs (only that it drew in two colours); the vblank
counter's accuracy; a layer sample off by less than 1/256 of a pixel; a
plane commit at the album's sizes; the overlays with a build that has
no layers (the probe's detection is written, not run without them).

### The album under Linux

[`../album/album.c`](../album/album.c) is the photo album (`sw/album.c`)
as a user program on this driver: `/init` of the kernel that
`tools/rv64_soc_build.sh linux-album` builds, with two of the JPEG
corpus's generated pictures in its initramfs (`/album/0.jpg`, 128 x 96,
and `/album/1.jpg`, an upright 192 x 256: the Mandelbrot set, no
photograph of anything). MIT, no C library. It:

1. asks the driver (`GET_PARAM`) for the decoders it set up and JPEG's
   layout, and finds the mode and the three planes by their properties
   (one `OBJ_GETPROPERTIES` a plane and one `GETPROPERTY` a property id,
   cached: the test program above asked several hundred times);
2. for each photograph: reads its size from its frame header, chooses
   the reduced scale as `sw/album.c` does (1/2 and 1/4 here: 64 x 48 and
   48 x 64), makes a dumb buffer the picture's size (and a framebuffer of
   it) and then one for the stream, copies the JPEG in, decodes it in one
   submission (DEC_START with LAST, DEC_WAIT, SET_DST, YUV_BLIT BT.601
   full range, DEC_RELEASE), waits on the fence, and destroys the
   stream's buffer;
3. before photo 0's decode, submits nine bad decoder submissions, each
   against one of the rules above, and requires `EINVAL` for each; then
   photo 0 at 1/1, 128 x 96, which the 64 x 64 slots cannot hold, and
   requires `EIO` from WAIT (the decoder's refusal, error 5) before the
   real decodes run on the reset GPU;
4. shows the album on the two overlays with the primary off, one atomic
   commit with `PAGE_FLIP_EVENT` a configuration, the event read before
   the next, four frames a phase, 21 configurations (`frame_views`):
   A at its fit (1:1 here), zoomed to 2x while it moves, panned at 2x;
   B on the upper overlay at 2x of its fit, its plane alpha from 63 to
   255 over A — **the crossfade**; A off, B zoomed out to its fit (4/3x,
   48 x 36 of it across the 64 x 48 screen) while it pans; then **the
   scroll**, the two CRTC rectangles moving 16 pixels a frame, B out to
   the left and A in from the right, until A alone is where it began.
   Every source rectangle stays inside its picture, and every CRTC edge
   on the screen is at its picture's edge on a doubleword of the buffer,
   so the driver refuses none of them.

`linux_shows_the_photo_album` (`#[ignore]`, an hour) boots it on
`rv64_soc_sim` and checks the program's lines in order, the driver's
line naming error 5 at the DEC_WAIT's ring offset (`0x10`) with JPEG's
status `0x08` (a picture the layout cannot hold), no kernel warning,
every buffer in the display region; **the two pictures the GPU took**,
copied out of RAM in the clock it took each, against ffmpeg's whole
pictures averaged (within 6, as `tests/rv64_soc.rs` holds the bare-metal
album); **both buffers in RAM at the end against the reference's
YUV_BLIT, pixel for pixel**; and **every frame of the pixel stream**:
from the first that is configuration 0, the 21 configurations in order,
each whole for at least a frame, none skipped, the last to the end, each
equal in every pixel to the reference's layers (`tests/rv64_soc/gpu.rs`)
composed from layer registers the test works out from the planes'
rectangles by this README's rules (`overlay_layer`), not from the
driver's code. Two quick tests hold the frame check to made-up frames
(a configuration skipped, shown again, torn, shown early; the last never
reached; a frame after it) and the script to its pictures' bounds.

**Run on 10 December 2026, passed** (the album program and driver of
`31ab64b3`, before the ring left the pool and before the album gave
each stream's buffer back; the run after those is below):

```text
gpu2d 10020000.gpu: gpu2d version 5, 64x48 RGB565, decoders 0x3, ring at 0x818b0000, display region 0x818b0000+0x750000, irq 2, 2 overlay planes
album: card0 is gpu2d 1.0, GPU version 5, decoders set up 0x3, JPEG's slots hold 64x64
album: mode 64x48, crtc 48, planes 35 (primary), 38 and 43 (overlays)
album: photo 0 128x96, 3582 bytes, at 1/2: 64x48, stream at 0x818b1000, picture at 0x818b4000 pitch 128
album: photo 1 192x256, 11384 bytes, at 1/4: 48x64, stream at 0x818b8000, picture at 0x818b6000 pitch 96
album: 9 bad decoder submissions refused
album: photo 0 at 1/1 is 128x96, more than the slots hold: fence 1 lost to the decoder's refusal (EIO)gpu2d 10020000.gpu: [drm] engine halted: error 5 at ring offset 0x10, decoder 0 refused its stream (status 0x08); resetting
album: photo 0 decoded and blitted, fence 2, in 5306300 ns
album: photo 1 decoded and blitted, fence 3, in 12821500 ns
album: 4 frames a phase, 21 configurations
album: 21 commits in 119647400 ns; a commit to its event 4620000 to 7543100 ns, mean 5521100; the ioctl 4242200 to 7349800, mean 5325438
album: event sequences 7 10 12 15 18 20 23 25 28 30 33 34 37 39 41 44 45 48 51 56 59
album: done
```

Both pictures within **3** of ffmpeg's averaged; both buffers equal to
the reference's blits; **all 21 configurations shown, in order, each
equal to the reference in every pixel**, for 10, 9, 8, 9, 7, 9, 7, 9, 8,
10, 9, 9, 8, 7, 9, 7, 11, 10, 12 and 10 frames, the last for 23 until
the end; none merged (no two neighbours render alike). **32 703 501
clocks**, 23 175 338 instructions, in 3 951 s (8 278 clocks a second),
`VmHWM` 78 MB.

**Second run, the same day: passed**, on `579b7319`: the ring the
region's last page (`ring at 0x81fff000` on the probe line), and the
album making each picture's buffer before its stream's and giving the
stream's back after the decode. The same checks, the same result: both
pictures within 3, both buffers equal to the reference's blits, all 21
configurations in order and equal to the reference in every pixel (for
8, 9, 8, 9, 7, 9, 7, 9, 9, 8, 9, 9, 8, 8, 8, 7, 11, 11, 10 and 9 frames,
the last for 24). The pool's runs as printed: the console at the
region's start, photo 0's picture at `0x818b2000` and stream at
`0x818b4000`, then **photo 1's picture at `0x818b4000`, the run photo
0's stream gave back**, and its stream at `0x818b8000`. A commit to its
event 39 836 to 74 264 clocks (mean 53 883), the ioctl alone 37 936 to
72 135; decodes 53 149 and 127 884 clocks; **32 808 180 clocks**, 23 199 663
instructions, in 4 295 s (7 639 clocks a second, at a load average of
about 30). `linux_shows_and_draws_through_the_gpu` was not run again
after the ring moved: its program is unchanged, and this run drives the
same ring, fences and engine-error path. *(Run since: The runs,
fourth.)*

**Third run, 12 December 2026: passed**, on `master` at `ba5f0d2c` (with
documentation commits only on top),
the album kernel rebuilt (`tools/rv64_soc_build.sh linux-album`) for the
two changes since the second: the device tree's `random.trust_cpu=off`
(kernel command line `earlycon=sbi console=ttyS0,115200
random.trust_cpu=off`, read off the run's console) and the driver's
`hang_ms` parameter, which this kernel leaves at its 2 s default (no
`gpu2d_drv.hang_ms` on the line, as the build script intends). Release
build, alone on a machine at a load average of 9 to 11. The same checks,
the same result: both pictures within 3 of ffmpeg's averaged, both
buffers equal to the reference's blits, all 21 configurations in order
and equal to the reference in every pixel (for 9, 11, 9, 9, 8, 8, 8, 8,
9, 11, 10, 9, 9, 7, 8, 8, 12, 11, 12 and 9 frames, the last for 28), none
merged; the pool's runs as in the second (photo 0's picture at
`0x818b2000`, stream at `0x818b4000`, photo 1's picture at `0x818b4000`,
stream at `0x818b8000`); the engine error at ring offset `0x10` with
status `0x08`; no kernel warning. A commit to its event 47 279 to 73 313
clocks (mean 57 328), the ioctl alone 38 855 to 71 174 (mean 54 890).
**34 272 671 clocks**, 23 677 899 instructions, in 4 229 s (8 104
clocks a second), `VmHWM` 76 MB: **1 464 491 clocks more than the
second run** (32 808 180). Where they went is *not broken down*; one
part is visible in the program's own lines: photo 0's decode after the
reset, submission to fence, printed 12 493 900 ns, about **124 900
clocks against the second run's 53 149**, while photo 1's is unchanged
(12 829 800 ns, about 128 300 clocks). Why the first decode after the
reset doubled was not looked into; that the result is unaffected is
what the test checks.

**What a frame costs.** Linux's clock counts the simulation's clocks at
10 MHz (`mtime` every clock), so a nanosecond here is a hundredth of a
clock: a commit to its event took **46 200 to 75 431 clocks, 55 211 on
average**, nearly all of it inside the blocking `DRM_IOCTL_MODE_ATOMIC`
(53 254 on average: building the state, the checks, the flush, the wait
for the FLIP interrupt), against the raster's 6 384-clock frame. So
**the simulation shows each configuration for about nine frames, not
one**: on this 64 x 48 raster a frame is shorter than a commit. The
event sequences are the vblank counter's, which counts only while DRM
holds the interrupt on (`vblank_disable_immediate`), so they are not
frames. A decode, submission to fence: 53 063 clocks for photo 0 at 1/2
and 128 215 for photo 1 at 1/4, against 40 294 and 116 060 for the
bare-metal album's DEC_START to FENCE: about 12 000 clocks of Linux
around each.

**On the board, as arithmetic** (not run): its frame is 1 300 lines of
1 282 clocks, 1 666 600 clocks at 100 MHz for 60 frames a second
(gpu2d's assumed timing). The worst commit measured here, 75 431 clocks,
is 4.5 % of that; the mean 3.3 %. At the simulation's speed the core
could commit some 1 800 configurations a second, so **the album would
run at the panel's 60 frames a second, one commit a frame**, as long as
the board's core is no more than about **22 times slower** than the
simulated one (1 666 600 / 75 431). That factor is the open question:
the simulation's RAM answers in the clock and the core has no cache,
while the board's SDRAM takes 4 to 9 clocks a doubleword (gpu2d's model,
*quoted*), so every fetch and load pays it; how much slower that makes a
DRM commit was not measured. The GPU's side was measured by gpu2d's own
margin tests, not here: two layers at 2x fit the board's memory at
100 MHz, two at 1x do not (its README, "What fits"); the album's scroll
shows two layers side by side at the fits' zoom, whose traffic was not
measured.

## Building

```sh
tools/rv64_soc_fetch.sh
tools/rv64_soc_build.sh linux-gpu2d
tools/rv64_soc_build.sh linux-album
cargo test --release --features ip,verilog,sim --test rv64_soc_linux_gpu -- --ignored --nocapture
```

The build makes `~/.cache/reticle/rv64-soc/linux-gpu2d-src`, a copy of
the fetched kernel tree in hard links, replaces two files there by
fresh copies (`drivers/gpu/drm/Kconfig` and `Makefile`, each with one
line appended that names the driver's directory), copies this
directory's driver files in, configures with `allnoconfig` over
`sw/linux.config` and `gpu2d.config` (every line checked to have been
taken), installs the uapi headers, builds `gpu2d_test.c` against them,
and builds `Image-gpu2d` and `opensbi_linux_gpu2d.bin` into
`~/.cache/reticle/rv64-soc/out/`. The fetched tree is never written.
`linux-album` does the same in trees of its own (`linux-album-src`,
`linux-album`), with `../album/album.c` as `/init` and the two
pictures, into `Image-album` and `opensbi_linux_album.bin`. The two long
tests take a lock, so `--ignored` runs them one after the other: two
hours.

## Device tree

The driver uses the `gpu@10020000` node as `sw/rv64_soc.dts` has it:
`reg`, `interrupts`, and `memory-region` with `memory-region-names`
`display` (required), `jpeg`, `mpeg2` (and `h264` for a build with that
decoder). It needs no change to it. Each decoder's slots are sized from
its own layout (`DEC_LAYOUT_JPEG`, `_MPEG2`, `_H264`) from interface
version 5, where the decoders' layouts differ and `DEC_LAYOUT` reads the
largest, and from `DEC_LAYOUT` before.

**For the board's 720 x 1280** the display region must hold what DRM
allocates from it at once. The coherent pool hands out a power of two
of pages for each allocation, **aligned to its own size from the pool's
start** (`bitmap_find_free_region` under `dma_alloc_from_coherent`,
*read in the kernel's source*), so what matters is how many aligned
blocks fit, not the bytes. The board's region is 7 488 KiB, 1 872 pages;
the pool is 1 871 of them since the ring moved out of it:

- a framebuffer or a photograph's buffer of up to 768 x 1280 RGB565
  (1 966 080 bytes) is a 2 MiB block, 512 pages: blocks at pages 0, 512
  and 1 024 fit, **three of them**, and 335 pages (1.3 MiB) are left
  above;
- the fbdev console's framebuffer takes one at boot, so a program has
  two: a double-buffered primary, or **the album's two pictures**;
- the album's stream buffer, which it holds only while one photograph
  decodes (it makes the picture's buffer first and gives the stream's
  back after), must fit the rest: **a JPEG of at most 1 MiB** (256 pages
  at page 1 536); a larger one needs a larger region. Every number here
  is *arithmetic, not run*: the simulations' buffers are a few KiB.

For photographs of a few megabytes, as a phone writes them, the region
would need an aligned 4 MiB block beside the three 2 MiB ones: 10 MiB
at the least (the console at page 0, a picture at 512, the stream at
1 024, the other picture at 2 048), and **12 MiB in the order the album
allocates** (the console at 0, the pictures at 512 and 1 024, so the
stream's first free 4 MiB block starts at 2 048), plus the ring's page:
2.7 or 4.7 MiB more than the tree gives it today, which Linux would lose
(*arithmetic*). Or the console could go (`CONFIG_DRM_FBDEV_EMULATION`
off), which frees one 2 MiB block: in the album's order the pictures
then take pages 0 and 512, and a stream of up to 2 MiB fits at 1 024 of
today's region.

*What this said before, and why it was wrong:* "the fbdev console's
framebuffer and a program's two (2 MiB each, rounded from 1.8 MB) and
the ring (4 KiB): a little over 6 MiB, which the board tree's 7.3 MiB
region holds". It counted bytes. The ring was then the pool's first
allocation, at page 0 (the probe line printed it at the region's
start), which spoiled the first 2 MiB block, and the third does not fit
above 1 536 pages: **two** 2 MiB buffers fitted, not three, so a
program's second framebuffer would have failed beside the console. The
ring is now the region's last page, outside the pool.
