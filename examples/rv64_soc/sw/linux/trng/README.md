# A Linux hwrng driver for `trng`

A driver for the random number generator
[`trng`](../../../../../ip/crypto/trng/README.md) as
[`examples/rv64_soc`](../../../README.md) builds it (`rng@10030000`,
`compatible = "reticle,trng"`), kept here as source and built into the
kernel by `tools/rv64_soc_build.sh linux-trng`. Nothing of the kernel is
committed.

**Licence.** `reticle-trng.c`, `Kconfig`, `Makefile` and `trng_test.c` are
**`GPL-2.0-only OR MIT`** (`MODULE_LICENSE("Dual MIT/GPL")`), each saying
so in its SPDX line; this README and `trng.config` are MIT like the rest
of the repository.

| file | |
|---|---|
| `reticle-trng.c` | the driver |
| `Kconfig`, `Makefile` | copied into the kernel tree as `drivers/char/hw_random/reticle-trng/` |
| `trng.config` | the configuration fragment, over `sw/linux.config` |
| `trng_test.c` | `/init` of that kernel: reads 64 bytes from `/dev/hwrng` and prints them, then reads `seed` from user mode in a child and says how the child ended |

## What it does

- **Registers with the `hw_random` framework** (`devm_hwrng_register`), so
  `/dev/hwrng` reads the device and the framework's kthread feeds the
  kernel's entropy pool, crediting `quality` bits per 1024 bits read.
- **Polls.** `read` takes DATA a 32-bit word at a time while
  `STATUS.READY` is set, and waits up to 100 ms for one when the caller
  may block. The interrupt (PLIC source 13) is not used: the framework
  reads in its own thread, and a word is never more than a block of raw
  samples away.
- **A health-test failure is an error, once.** With `STATUS.ERROR` set,
  `read` returns what it had or `-EIO`, and logs the STATUS and FAILS
  registers once. The device withholds everything until restarted; the
  driver restarts it (`CTRL.RESTART`) only from `init`, that is when the
  framework next selects it, not on its own in the middle of reading.
- **`cleanup`** writes `CTRL = 0`: the rings stop and the output is emptied.
- **The simulation stand-in is refused.** A device whose `VERSION[31]` is
  set is `trng`'s deterministic stand-in and has no entropy; the probe
  fails with a message saying so, unless `reticle_trng.allow_standin=1`,
  in which case it registers with **quality 1** (the framework turns 0
  into its full default of 1024, so 1 is the least it can be told) and
  warns.

**`quality` defaults to 512**: half a bit per bit read. ip/crypto/trng's
README, §8, has the one part's measurement it rests on: 0.818 bits per
raw sample, and SHA-256 over 1 024 samples a block, which SP 800-90B
would credit at full entropy. Half is what is claimed because it was one
part, at one temperature, on one day. It is a module parameter, and
`/sys/class/misc/hw_random/rng_quality` changes it at run time.

## What was tested

**Built, warning-free.** `tools/rv64_soc_build.sh linux-trng` builds the
driver with `W=1` before the kernel (no warning) and then the kernel,
Linux 7.3.8 with clang 22, into `opensbi_linux_trng.bin`.

**Booted, in simulation, on 2026-12-10.**
`trng::linux_reads_the_trng_through_dev_hwrng` (`tests/rv64_soc/trng.rs`,
`#[ignore]`d) runs that image on `rv64_soc_sim` on the compiled engine:
27.25 million clocks, 62 minutes of a release build. The console said:

```text
Kernel command line: earlycon=sbi console=ttyS0,115200 reticle_trng.allow_standin=1
reticle-trng 10030000.rng: SIMULATION STAND-IN: NOT ENTROPY. Registered with quality 1 because allow_standin=1
reticle-trng 10030000.rng: TRNG 0.1.0, 8 rings, SHA-256 conditioning, quality 1
Run /init as init process
trng init: /dev/hwrng b76b0c7cd67940d6bf4d2b664e7702a2382098bdbb5f23550ec73af8fe96b7414fd3f3eb8d934b3b51befb708b052d283ec0a10bef16f7a4e7b451c0150f18a6
trng init: done
```

So the driver bound to the node, read ID and VERSION, recognised the
stand-in and registered it only because the command line said so, the
`hw_random` framework took it, and a read of `/dev/hwrng` returned 64
bytes. **Those bytes are the stand-in's, not entropy**: the test shows
the driver and the framework work, nothing more.

**Booted again, on 2026-12-11**, with the core's Zkr `seed` CSR in the
system and the device tree's `random.trust_cpu=off`: passed, 28 683 307
clocks (63 minutes). The command line was
`earlycon=sbi console=ttyS0,115200 random.trust_cpu=off reticle_trng.allow_standin=1`,
the driver's two lines the same, `/dev/hwrng` gave 64 bytes, and `/init`
now also reads `seed` from user mode in a child, which the kernel killed
with SIGILL (`trng init: seed from user mode: SIGILL`). The test counted
the kernel's own reads of `seed`; `examples/rv64_soc/README.md`, *Linux
and Zkr*, has them.

**Not tested**: on a part (the SoC has not been on one); the refusal of
the stand-in without `allow_standin` (read in the code, not run); the
error path, `-EIO` after a health-test failure; the kernel's pool
crediting `quality`; a module build (the kernel has no module support).
