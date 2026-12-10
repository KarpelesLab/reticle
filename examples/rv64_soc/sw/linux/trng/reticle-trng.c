// SPDX-License-Identifier: GPL-2.0-only OR MIT
/*
 * reticle-trng.c -- a hwrng driver for Reticle's ring-oscillator TRNG
 * (ip/crypto/trng in the Reticle repository), as examples/rv64_soc builds
 * it: compatible "reticle,trng".
 *
 * Registers the device with the kernel's hw_random framework, so that
 * /dev/hwrng reads it and the framework's kthread feeds the kernel's
 * entropy pool from it, crediting `quality` bits per 1024 read.
 *
 * The device conditions its raw samples itself (SHA-256 by default) and
 * withholds everything while a NIST SP 800-90B health test has failed;
 * DATA holds one 32-bit conditioned word at a time, read to consume. This
 * driver polls STATUS.READY; it does not use the interrupt.
 *
 * A device built with the simulation stand-in (VERSION bit 31) has NO
 * entropy: every word it gives follows from a constant in its RTL. The
 * driver refuses it unless `allow_standin=1`, and then registers it with
 * a quality of 1, so that it credits next to nothing. README.md beside this
 * file says what was tested and how.
 */

#include <linux/delay.h>
#include <linux/hw_random.h>
#include <linux/io.h>
#include <linux/iopoll.h>
#include <linux/module.h>
#include <linux/of.h>
#include <linux/platform_device.h>

#define TRNG_ID		0x00
#define TRNG_VERSION	0x04
#define TRNG_PARAMS	0x08
#define TRNG_CTRL	0x10
#define TRNG_STATUS	0x14
#define TRNG_DATA	0x1c
#define TRNG_FAILS	0x28

#define TRNG_ID_VALUE		0x474e5254	/* "TRNG" in memory order */
#define TRNG_VERSION_STANDIN	BIT(31)
#define TRNG_VERSION_MAJOR(v)	(((v) >> 16) & 0xff)

#define TRNG_CTRL_EN		BIT(0)
#define TRNG_CTRL_RESTART	BIT(8)

#define TRNG_STATUS_READY	BIT(0)
#define TRNG_STATUS_ERROR	BIT(1)
#define TRNG_STATUS_STARTUP	BIT(2)

static bool allow_standin;
module_param(allow_standin, bool, 0444);
MODULE_PARM_DESC(allow_standin,
		 "register a simulation stand-in (NOT ENTROPY), crediting nothing");

/*
 * Entropy credited per 1024 bits read. ip/crypto/trng/README.md,
 * "Measuring a part", has where this number comes from: one part, one
 * day. Change it at run time through
 * /sys/class/misc/hw_random/rng_quality.
 */
static ushort quality = 512;
module_param(quality, ushort, 0444);
MODULE_PARM_DESC(quality, "entropy per 1024 bits read (default 512)");

struct reticle_trng {
	struct hwrng rng;
	void __iomem *base;
	struct device *dev;
	bool failed;
};

static int reticle_trng_init(struct hwrng *rng)
{
	struct reticle_trng *t = container_of(rng, struct reticle_trng, rng);

	/* EN; a RESTART only when a health test has failed. */
	if (readl(t->base + TRNG_STATUS) & TRNG_STATUS_ERROR)
		writel(TRNG_CTRL_EN | TRNG_CTRL_RESTART, t->base + TRNG_CTRL);
	else
		writel(TRNG_CTRL_EN, t->base + TRNG_CTRL);
	t->failed = false;
	return 0;
}

static void reticle_trng_cleanup(struct hwrng *rng)
{
	struct reticle_trng *t = container_of(rng, struct reticle_trng, rng);

	/* EN low: the rings stop and the output is emptied. */
	writel(0, t->base + TRNG_CTRL);
}

static int reticle_trng_read(struct hwrng *rng, void *buf, size_t max, bool wait)
{
	struct reticle_trng *t = container_of(rng, struct reticle_trng, rng);
	u8 *out = buf;
	size_t done = 0;

	while (done < max) {
		u32 status = readl(t->base + TRNG_STATUS);
		u32 word;
		size_t n;

		if (status & TRNG_STATUS_ERROR) {
			if (!t->failed) {
				u32 fails = readl(t->base + TRNG_FAILS);

				dev_err(t->dev,
					"health test failed (STATUS %#x, FAILS %#x); no output until it is restarted\n",
					status, fails);
				t->failed = true;
			}
			return done ? done : -EIO;
		}
		if (!(status & TRNG_STATUS_READY)) {
			if (done || !wait)
				break;
			/*
			 * A word is 512 raw samples away at most once the
			 * start-up test has passed; give it a generous 100 ms.
			 */
			if (readl_poll_timeout(t->base + TRNG_STATUS, status,
					       status & (TRNG_STATUS_READY | TRNG_STATUS_ERROR),
					       20, 100000))
				break;
			continue;
		}
		word = readl(t->base + TRNG_DATA);
		n = min_t(size_t, sizeof(word), max - done);
		memcpy(out + done, &word, n);
		done += n;
	}
	return done;
}

static int reticle_trng_probe(struct platform_device *pdev)
{
	struct device *dev = &pdev->dev;
	struct reticle_trng *t;
	u32 id, version, params;

	t = devm_kzalloc(dev, sizeof(*t), GFP_KERNEL);
	if (!t)
		return -ENOMEM;
	t->dev = dev;
	t->base = devm_platform_ioremap_resource(pdev, 0);
	if (IS_ERR(t->base))
		return PTR_ERR(t->base);

	id = readl(t->base + TRNG_ID);
	if (id != TRNG_ID_VALUE)
		return dev_err_probe(dev, -ENODEV, "no TRNG here (ID %#x)\n", id);
	version = readl(t->base + TRNG_VERSION);
	params = readl(t->base + TRNG_PARAMS);
	if (TRNG_VERSION_MAJOR(version) != 0)
		return dev_err_probe(dev, -ENODEV, "unknown TRNG version %#x\n", version);

	t->rng.name = dev_name(dev);
	t->rng.init = reticle_trng_init;
	t->rng.cleanup = reticle_trng_cleanup;
	t->rng.read = reticle_trng_read;
	t->rng.quality = min_t(ushort, quality, 1024);

	if (version & TRNG_VERSION_STANDIN) {
		if (!allow_standin)
			return dev_err_probe(dev, -ENODEV,
					     "this TRNG is the simulation stand-in and has NO entropy; not registering it (allow_standin=1 overrides)\n");
		dev_warn(dev,
			 "SIMULATION STAND-IN: NOT ENTROPY. Registered with quality 1 because allow_standin=1\n");
		t->rng.quality = 1;
	}

	dev_info(dev, "TRNG %u.%u.%u, %u rings, %s conditioning, quality %u\n",
		 TRNG_VERSION_MAJOR(version), (version >> 8) & 0xff, version & 0xff,
		 params & 0x1f, (params & BIT(8)) ? "SHA-256" : "XOR-fold",
		 t->rng.quality);
	return devm_hwrng_register(dev, &t->rng);
}

static const struct of_device_id reticle_trng_of_match[] = {
	{ .compatible = "reticle,trng" },
	{ }
};
MODULE_DEVICE_TABLE(of, reticle_trng_of_match);

static struct platform_driver reticle_trng_driver = {
	.probe = reticle_trng_probe,
	.driver = {
		.name = "reticle-trng",
		.of_match_table = reticle_trng_of_match,
	},
};
module_platform_driver(reticle_trng_driver);

MODULE_DESCRIPTION("Reticle ring-oscillator TRNG");
MODULE_LICENSE("Dual MIT/GPL");
