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
  driver makes that reserved region the device's coherent DMA pool
  (`dma_declare_coherent_memory`), so dumb buffers, the fbdev console's
  buffer and the command ring are all in it, and the GPU never touches
  memory the kernel owns. The tree needs no change for this: the region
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

So the photo album's configurations (`sw/album.c`: a photograph's
surface at a sub-pixel origin and a zoom, a second one crossfading over
it by its alpha) are commits of one or two overlays with the primary
off — *not run*: the album under Linux would also need its JPEG decodes
through the ring and its surfaces from the pool, which nothing here
does. Its surfaces are 768 pixels wide beside the panel's 720, so
framebuffers may be up to 8192 x 8192.

## The interface (`gpu2d_drm.h`)

Besides the generic KMS and dumb-buffer ioctls, three of its own on the
card node, open to whoever may open it:

| ioctl | in | out | |
|---|---|---|---|
| `DRM_IOCTL_GPU2D_GEM_INFO` | `handle` | `address`, `size` | where the GPU sees a buffer object: what a program puts in SET_DST, SET_SRC, SET_SRC2 and DEC_START |
| `DRM_IOCTL_GPU2D_SUBMIT` | `commands` (a pointer), `size` (bytes, a multiple of 8, 8 to 4 080) | `fence` | checks the commands, copies them into the ring, queues a FENCE of the driver's after them, moves `CMD_TAIL`; waits (interruptibly) for room in the ring if it is full |
| `DRM_IOCTL_GPU2D_WAIT` | `fence`, `timeout_ns` | | 0 when the GPU has reached it; `ETIME` on the timeout; `EIO` if the engine halted on an error before reaching it |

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
SET_SRC2: from its base to `base + stride (height - 1) + 2 width`) and
every bitstream (DEC_START: its address and length) must lie inside the
display region and off the ring. The GPU clips its drawing to the
surfaces (its README, *Clipping*), and the surfaces it holds between
submissions were all checked, so it reads and writes nothing else.

What that does not do: keep one client's buffers from another's (every
buffer is in the one region, and any client may name any address in
it), nor stop a decoder's bitstream fetch reading up to a chunk past the
stream's end. A client that halts the engine (a SCALE source outside its
surface, a slot not held, a bad stream) costs every client what was
queued after it: on the next submission or wait the driver resets the
engine and the decoders (`CTRL` RESET), drops what was queued, and
waiters for those fences get `EIO`.
That path is exercised: *What was tested*, *The engine error*.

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

The last boots OpenSBI and the kernel with the driver on `rv64_soc_sim` —
the GPU, its decoders and display in the simulation from reset, which
the other Linux test leaves out — and runs `gpu2d_test.c` as `/init`.
It requires, on the console decoded from `uart_tx`: the driver's probe
line (with `2 overlay planes`), DRM's `Initialized gpu2d 1.0.0 ... on
minor 0`, the fbdev console's `fb0: gpu2ddrmfb frame buffer device`,
the driver's `engine halted: error 3 at ring offset 0xd8; resetting`, no
kernel warning, and the program's lines in order, which means:
`/dev/tty1` written; the card named `gpu2d 1.0`; one CRTC, one
connector, one mode, 64 x 48; two dumb buffers made, framebuffers of
them, their GPU addresses; one submission drawing both pictures, its
fence 1 reached through the FENCE interrupt; the two bad submissions
refused; **the engine error** (below); SETCRTC to A returned; a page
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

What it would not catch: anything at the board's size or memory speed
(an underrun, a mode at 720 x 1280, the pool's power-of-two allocations
at 1.8 MB a framebuffer, two layers' traffic); the decoders through the
driver; an engine error other than SCALE's error 3, or one with a
decoder busy (RESET resets the decoders too: not exercised); two
clients; FILL with the GPU's own scheduling under load; the fbdev
console's glyphs (only that it drew in two colours); the vblank
counter's accuracy; a layer sample off by less than 1/256 of a pixel; a
plane commit at the album's sizes; the overlays with a build that has
no layers (the probe's detection is written, not run without them).

## Building

```sh
tools/rv64_soc_fetch.sh
tools/rv64_soc_build.sh linux-gpu2d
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

## Device tree

The driver uses the `gpu@10020000` node as `sw/rv64_soc.dts` has it:
`reg`, `interrupts`, and `memory-region` with `memory-region-names`
`display` (required), `jpeg`, `mpeg2` (and `h264` for a build with that
decoder). It needs no change to it. Each decoder's slots are sized from
its own layout (`DEC_LAYOUT_JPEG`, `_MPEG2`, `_H264`) from interface
version 5, where the decoders' layouts differ and `DEC_LAYOUT` reads the
largest, and from `DEC_LAYOUT` before.

**For the board's 720 x 1280** the display region must hold what DRM
allocates from it at once, each allocation rounded up to a power of two
of pages by the coherent pool: the fbdev console's framebuffer and a
program's two (2 MiB each, rounded from 1.8 MB) and the ring (4 KiB):
a little over 6 MiB, which the board tree's 7.3 MiB region holds — but
not beside the photo album's two surfaces as well, which `sw/album.c`
places by address without asking the pool (*arithmetic, not run*). A
driver that shared the region with a program writing it directly would
need the pool to stay out of that part; this one does not arrange that.
