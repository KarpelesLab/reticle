// SPDX-License-Identifier: GPL-2.0-only OR MIT
//
// trng_test.c -- /init of the kernel tools/rv64_soc_build.sh (linux-trng)
// builds: reads 64 bytes from /dev/hwrng (misc 10:183, made by the
// initramfs list), which the reticle-trng driver serves, prints them in
// hex on the console; then reads Zkr's `seed` CSR from user mode in a
// child process, which must die of SIGILL (OpenSBI clears mseccfg.USEED,
// so only M and S may read it), and says how the child ended; and sleeps
// forever (init must not exit).
//
// A static RV64 Linux program with no C library, like sw/init.c. On
// rv64_soc_sim the bytes come from the TRNG's simulation stand-in: they
// show the driver and the framework work, and are NOT entropy.

#define SYS_openat 56
#define SYS_close 57
#define SYS_read 63
#define SYS_write 64
#define SYS_ppoll 73
#define SYS_exit 93
#define SYS_clone 220
#define SYS_wait4 260
#define AT_FDCWD -100
#define SIGILL 4
#define SIGCHLD 17

static long syscall4(long n, long a, long b, long c, long d)
{
	register long a0 __asm__("a0") = a;
	register long a1 __asm__("a1") = b;
	register long a2 __asm__("a2") = c;
	register long a3 __asm__("a3") = d;
	register long a7 __asm__("a7") = n;
	__asm__ volatile("ecall"
			 : "+r"(a0)
			 : "r"(a1), "r"(a2), "r"(a3), "r"(a7)
			 : "memory");
	return a0;
}

static void put(const char *s, long n)
{
	syscall4(SYS_write, 1, (long)s, n, 0);
}

static long len(const char *s)
{
	long n = 0;
	while (s[n])
		n++;
	return n;
}

static void say(const char *s)
{
	put(s, len(s));
}

static void hex(const unsigned char *b, long n)
{
	static const char digits[] = "0123456789abcdef";
	char line[2 * 64 + 1];
	long k;

	for (k = 0; k < n; k++) {
		line[2 * k] = digits[b[k] >> 4];
		line[2 * k + 1] = digits[b[k] & 15];
	}
	line[2 * n] = '\n';
	put(line, 2 * n + 1);
}

// `seed` (0x015) read from user mode, the way Zkr says it must be
// accessed: with a write (csrrw). In a child, so that the trap it should
// take kills the child and not init. Prints how the child ended: SIGILL
// is right; a value printed means U may read the entropy source.
static void user_seed(void)
{
	long pid = syscall4(SYS_clone, SIGCHLD, 0, 0, 0);
	int status = 0;

	if (pid == 0) {
		unsigned long v;

		__asm__ volatile("csrrw %0, 0x015, zero" : "=r"(v));
		say("trng init: seed from user mode read ");
		hex((const unsigned char *)&v, sizeof v);
		syscall4(SYS_exit, 0, 0, 0, 0);
	}
	if (pid < 0) {
		say("trng init: clone failed\n");
		return;
	}
	syscall4(SYS_wait4, pid, (long)&status, 0, 0);
	if ((status & 0x7f) == SIGILL)
		say("trng init: seed from user mode: SIGILL\n");
	else if (status & 0x7f)
		say("trng init: seed from user mode: killed by another signal\n");
	else
		say("trng init: seed from user mode: no trap\n");
}

void _start(void)
{
	unsigned char buf[64];
	long fd, n, got = 0;

	fd = syscall4(SYS_openat, AT_FDCWD, (long)"/dev/hwrng", 0, 0);
	if (fd < 0) {
		say("trng init: cannot open /dev/hwrng\n");
	} else {
		while (got < (long)sizeof buf) {
			n = syscall4(SYS_read, fd, (long)(buf + got), sizeof buf - got, 0);
			if (n <= 0)
				break;
			got += n;
		}
		say("trng init: /dev/hwrng ");
		hex(buf, got);
		syscall4(SYS_close, fd, 0, 0, 0);
	}
	user_seed();
	say("trng init: done\n");
	for (;;)
		syscall4(SYS_ppoll, 0, 0, 0, 0);
}
