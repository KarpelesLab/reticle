// The target header the RISC-V architecture tests ask each implementation
// to supply, for the instruction-set model `tools/rv64imac_model.py` and
// its platform (RAM from address zero, the halt register at 0x1000_0000).
//
// Written here from the suite's own description of the macros
// (riscv-arch-test, doc/README and riscv-target/example-target), after
// tests/rv32imac_bench/arch/model_test.h. The model's platform has no
// console the tests need and no interrupt source they drive, so the I/O
// and interrupt macros are empty; halting is a store to the halt
// register, and the signature is whatever lies between
// `begin_signature` and `end_signature` when that happens.
#ifndef RV64IMAC_MODEL_TEST_H
#define RV64IMAC_MODEL_TEST_H

#define RVMODEL_BOOT

#define RVMODEL_HALT                                                    \
    li t0, 0x10000000;                                                  \
    sw zero, 0(t0);                                                     \
  rvmodel_spin:                                                         \
    j rvmodel_spin;

#define RVMODEL_DATA_BEGIN                                              \
    .align 4; .global begin_signature; begin_signature:

#define RVMODEL_DATA_END                                                \
    .align 4; .global end_signature; end_signature:

#define RVMODEL_IO_INIT
#define RVMODEL_IO_WRITE_STR(_SP, _STR)
#define RVMODEL_IO_CHECK()
#define RVMODEL_IO_ASSERT_GPR_EQ(_SP, _R, _I)
#define RVMODEL_IO_ASSERT_SFPR_EQ(_F, _R, _I)
#define RVMODEL_IO_ASSERT_DFPR_EQ(_D, _R, _I)

#define RVMODEL_SET_MSW_INT
#define RVMODEL_CLEAR_MSW_INT
#define RVMODEL_CLEAR_MTIMER_INT
#define RVMODEL_CLEAR_MEXT_INT

#endif
