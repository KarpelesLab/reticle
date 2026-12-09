// init.c -- the whole of the user space examples/rv64_soc boots into.
//
// A static RV64 Linux program with no C library: it writes one line to
// its standard output (the console the kernel opened for it from the
// initramfs's /dev/console) and then sleeps forever, because init must
// never exit. tools/rv64_soc_build.sh builds it with
//
//   clang --target=riscv64-unknown-linux-gnu -march=rv64imac -mabi=lp64 \
//       -nostdlib -static -ffreestanding -fuse-ld=lld -O2 -o init init.c
//
// and packs it into the kernel's built-in initramfs as /init.

#define SYS_write 64
#define SYS_ppoll 73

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

static const char line[] = "reticle init: hello\n";

void _start(void)
{
	syscall4(SYS_write, 1, (long)line, sizeof line - 1, 0);
	for (;;)
		syscall4(SYS_ppoll, 0, 0, 0, 0);
}
