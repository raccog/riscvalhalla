// riscv-hyp-tests' test_register.c for the lockstep run against Spike, less
// hfence_test: that one reads through guest TLB entries it has made stale on
// purpose, and whether an entry survives is the implementation's -- the hart
// keeps it, Spike walks again -- so the two rightly load different values.
// The plain run (make hyp-tests) keeps it.
#include <rvh_test.h>
#include <page_tables.h>

TEST_REGISTER(two_stage_translation);
TEST_REGISTER(second_stage_only_translation);
TEST_REGISTER(m_and_hs_using_vs_access);
TEST_REGISTER(check_xip_regs);
TEST_REGISTER(interrupt_tests);
TEST_REGISTER(virtual_instruction);
TEST_REGISTER(wfi_exception_tests);
TEST_REGISTER(tinst_tests);
