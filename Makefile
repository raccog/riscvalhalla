LIB_SRC  := src/elf.cpp src/rv64gc.cpp
TEST_SRC := tests/failures.cpp tests/simulate.cpp
LIB_OBJS  := $(LIB_SRC:%.cpp=obj_dir/%.o)
TEST_OBJS := $(TEST_SRC:%.cpp=obj_dir/%.o)

RISCV_PREFIX ?= riscv64-elf-

CXXFLAGS += -MMD -MP -Wall -Wextra -std=c++20 -Isrc -g

obj_dir/%.o: %.cpp
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) -c -o $@ $<

obj_dir/tests/%.o: tests/%.cpp
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) -c -o $@ $<

.PHONY: all check tests clean lint sim sail
all: obj_dir/failures
-include $(LIB_OBJS:.o=.d) $(TEST_OBJS:.o=.d)

# going to add RTL testbenches here
tests: obj_dir/failures obj_dir/simulate riscv-tests riscv-arch-test
	./obj_dir/failures
	./obj_dir/simulate

# Options go through SIM_ARGS, since make claims anything starting with a dash
# for itself: make sim SIM_ARGS=--trace riscv-tests/isa/rv64ui-p-add
sim: obj_dir/simulate riscv-tests riscv-arch-test
	./obj_dir/simulate $(SIM_ARGS) $(filter-out $@,$(MAKECMDGOALS))

# Runs the same ELFs through sail_riscv_sim (the golden reference) instead of
# our own simulator, e.g. make sail riscv-tests/isa/rv64ui-p-add
#
# Arch-test ELFs are self-checking and report failures by busy-waiting on a
# UART line-status bit our simulator stubs out but sail_riscv_sim does not,
# which hangs forever on any failing test. So for those, run the .sig.elf
# built alongside them instead: it just dumps its signature over HTIF, no
# self-check or UART polling. riscv-tests ELFs have no such variant and run
# as-is.
sail_target = $(if $(findstring /elfs/,$(1)),$(subst .elf,.sig.elf,$(subst /elfs/,/build/,$(1))),$(1))

# TRACE=True prints one line per retired instruction, same idea as
# ./obj_dir/simulate --trace: make sail TRACE=True riscv-tests/isa/rv64ui-p-add
ifeq ($(TRACE),True)
SAIL_TRACE_ARGS := --trace-instr
endif

sail: riscv-tests riscv-arch-test
	sail_riscv_sim --config $(CURDIR)/config/riscvalhalla-rv64im/sail.json $(SAIL_TRACE_ARGS) $(SAIL_ARGS) $(call sail_target,$(filter-out $@,$(MAKECMDGOALS)))

obj_dir/%: $(LIB_OBJS) obj_dir/tests/%.o
	@mkdir -p obj_dir
	clang++ $(CXXFLAGS) $^ -o $@

clean:
	rm -rf obj_dir

lint:
	@echo "No RTL yet - nothing to lint."

.PHONY: riscv-tests
riscv-tests:
	make -k -C riscv-tests/isa XLEN=64 RISCV_PREFIX=$(RISCV_PREFIX)

# riscv-arch-test tests are shaped by the DUT config they are generated
# against: they probe for whatever it claims to implement, and the reference
# signature they self-check against is compiled in. So they are built from
# config/riscvalhalla-rv64im, which describes this hart, and only for the
# extensions it has.
#
# Despite the name, EXTENSIONS selects by DIRECTORY under riscv-arch-test/tests
# -- the generator globs "*/<name>/*" -- so these are test-group names, which is
# why Sv and ExceptionsSv sit beside extension names like Zba. A group still has
# to survive the config's own filter: its tests name the extensions they need,
# and riscvalhalla-rv64gc.yaml has to claim them. The privileged groups also
# need include_priv_tests in test_config.yaml, without which they are dropped
# whole -- which is what made Svinval a no-op here until now.
ARCH_TEST_CONFIG     := $(CURDIR)/config/riscvalhalla-rv64im/test_config.yaml
ARCH_TEST_EXTENSIONS := I,M,Zicsr,Zmmul,Zicntr,Zifencei,Zalrsc,Zaamo,Zba,Zbb,Zbs,Sv,Svbare,Svade,Svinval,ExceptionsSv,Za64rs,Ssccptr,Sstvala,Sstvecd,Ssu64xl,Sscounterenw,Zicond,Zimop,Zihintntl,Zihintpause,Zca

.PHONY: riscv-arch-test
riscv-arch-test:
	make -k -C riscv-arch-test elfs CONFIG_FILES=$(ARCH_TEST_CONFIG) \
		EXTENSIONS=$(ARCH_TEST_EXTENSIONS)

RVCC      := riscv64-elf-gcc
RVOBJCOPY := riscv64-elf-objcopy
RVFLAGS   := -march=rv64gc -mabi=lp64d
