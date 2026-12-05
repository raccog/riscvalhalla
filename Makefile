LIB_SRC  := src/clint.cpp src/commit.cpp src/elf.cpp src/gdbstub.cpp src/platform.cpp src/plic.cpp src/rv64gc.cpp src/softfp.cpp src/uart.cpp src/vector.cpp src/zimt.cpp
TEST_SRC := tests/clint.cpp tests/failures.cpp tests/fpu.cpp tests/gdbstub.cpp tests/platform.cpp tests/plic.cpp tests/simulate.cpp tests/tlb.cpp tests/uart.cpp tests/sstc.cpp tests/sscofpmf.cpp tests/ssnpm.cpp tests/zimt.cpp tests/stateen.cpp tests/svpbmt.cpp tests/svnapot.cpp tests/zic64b.cpp tests/zicbom.cpp tests/zicboz.cpp tests/zcb.cpp tests/zfa.cpp tests/zfhmin.cpp tests/legality.cpp tests/hypervisor.cpp
TOOL_SRC := tools/machine.cpp
LIB_OBJS  := $(LIB_SRC:%.cpp=obj_dir/%.o)
TEST_OBJS := $(TEST_SRC:%.cpp=obj_dir/%.o)
TOOL_OBJS := $(TOOL_SRC:%.cpp=obj_dir/%.o)

RISCV_PREFIX ?= riscv64-elf-
H_TESTS := obj_dir/h/hypervisor.elf
ZIMT_TESTS := obj_dir/zimt-elf/zimt_test.elf
ZIMT_SIM_ARGS := --zimt --ram 8 --max-steps 2000000000
PMM_TESTS := obj_dir/pmm-elf/pmm_test.elf

# riscv-hyp-tests (github.com/josecm/riscv-hyp-tests), cloned beside Spike.
# It wants newlib's headers, which the Homebrew toolchain lacks, and nothing
# else from newlib. The tests and cosim-tests targets run it when it is there.
HYP_DIR ?= $(HOME)/riscv/src/riscv-hyp-tests
HYP_LIBC_INCLUDE ?= $(HOME)/riscv/riscv64-unknown-elf/include
HYP_HAVE := $(wildcard $(HYP_DIR)/rvh_test.c)

# override, so flags given on the command line (CXXFLAGS=-O2) are added to
# these rather than replacing them.
override CXXFLAGS += -MMD -MP -Wall -Wextra -std=c++20 -Isrc -g

# The debug build records commits (--commit-log); release and PGO do not,
# which spares them the hooks' cost (see COMMIT_RECORDING in rv64gc.h).
RECORD_FLAGS := -DRVH_COMMIT_LOG

obj_dir/%.o: %.cpp
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) $(RECORD_FLAGS) -c -o $@ $<

obj_dir/tests/%.o: tests/%.cpp
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) $(RECORD_FLAGS) -c -o $@ $<

.PHONY: all check tests clean lint sim sail saildiff dtb boot boot-zimt boot-kasan release pgo
all: obj_dir/failures obj_dir/machine obj_dir/riscvalhalla.dtb
-include $(LIB_OBJS:.o=.d) $(TEST_OBJS:.o=.d) $(TOOL_OBJS:.o=.d)

# going to add RTL testbenches here
tests: obj_dir/clint obj_dir/gdbstub obj_dir/uart obj_dir/plic obj_dir/tlb obj_dir/platform obj_dir/failures obj_dir/fpu obj_dir/sstc obj_dir/sscofpmf obj_dir/stateen obj_dir/ssnpm obj_dir/zimt obj_dir/svpbmt obj_dir/svnapot obj_dir/zic64b obj_dir/zicbom obj_dir/zicboz obj_dir/zcb obj_dir/zfa obj_dir/zfhmin obj_dir/legality obj_dir/pmp obj_dir/hypervisor obj_dir/simulate riscv-tests riscv-arch-test $(H_TESTS) $(ZIMT_TESTS) $(PMM_TESTS)
	./obj_dir/clint
	./obj_dir/uart
	./obj_dir/plic
	./obj_dir/tlb
	./obj_dir/platform
	./obj_dir/failures
	./obj_dir/fpu
	./obj_dir/sstc
	./obj_dir/sscofpmf
	./obj_dir/stateen
	./obj_dir/ssnpm
	./obj_dir/zimt
	./obj_dir/svpbmt
	./obj_dir/svnapot
	./obj_dir/zicbom
	./obj_dir/zicboz
	./obj_dir/zic64b
	./obj_dir/zcb
	./obj_dir/zfa
	./obj_dir/zfhmin
	./obj_dir/legality
	./obj_dir/pmp
	./obj_dir/hypervisor
	./obj_dir/gdbstub
	for t in $(H_TESTS); do ./obj_dir/simulate $$t || exit 1; done
	for t in $(ZIMT_TESTS); do ./obj_dir/simulate $(ZIMT_SIM_ARGS) $$t || exit 1; done
	for t in $(PMM_TESTS); do ./obj_dir/simulate $$t || exit 1; done
	$(if $(HYP_HAVE),$(MAKE) hyp-tests)
	# Last: it exits non-zero over the 40 known failures (see AGENTS.md).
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
	sail_riscv_sim --config $(CURDIR)/config/riscvalhalla-rv64gc/sail.json $(SAIL_TRACE_ARGS) $(SAIL_ARGS) $(call sail_target,$(filter-out $@,$(MAKECMDGOALS)))

# Diffs our PC stream against sail's on the same ELF and names the step where
# they part company, for a failure whose own diagnostics do not localize it:
#
#   make saildiff riscv-arch-test/work/riscvalhalla-rv64gc/elfs/rv64i/Zca/Zca-c.andi-00.elf
#
# Only the PCs are compared. Our --trace prints the whole fetched word for a
# 16-bit instruction where sail prints just the halfword, so diffing the
# encoding column would report every compressed instruction as a difference.
# Both traces and the diff are left in obj_dir/saildiff for a closer look.
# The trace window is cut from ours.trace, one line further down than the
# line the diff names, since that file carries a header row and ours.pc does
# not -- so the divergence lands third of the five lines printed.
#
# Both simulators are expected to exit non-zero here -- a test worth diffing is
# a test that fails -- so neither status gates the diff.
saildiff: obj_dir/simulate riscv-tests riscv-arch-test
	@mkdir -p obj_dir/saildiff
	@elf=$(call sail_target,$(filter-out $@,$(MAKECMDGOALS))); out=obj_dir/saildiff; \
	  ./obj_dir/simulate --trace $(SIM_ARGS) $$elf > $$out/ours.trace 2>&1 || true; \
	  awk 'NR > 1 && length($$2) == 16 && $$2 ~ /^[0-9a-f]+$$/ { print $$2 }' \
	      $$out/ours.trace > $$out/ours.pc; \
	  sail_riscv_sim --config $(CURDIR)/config/riscvalhalla-rv64gc/sail.json \
	      --trace-instr $$elf > $$out/sail.trace 2>&1 || true; \
	  sed -n 's/^\[[0-9]*\] \[[^]]*\]: 0x\([0-9A-F]*\) .*/\1/p' $$out/sail.trace \
	      | tr 'A-F' 'a-f' > $$out/sail.pc; \
	  echo "$$elf"; \
	  echo "ours: $$(wc -l < $$out/ours.pc | tr -d ' ') steps,"\
	       "sail: $$(wc -l < $$out/sail.pc | tr -d ' ') steps"; \
	  diff $$out/ours.pc $$out/sail.pc > $$out/pc.diff || true; \
	  if [ ! -s $$out/pc.diff ]; then echo "PC streams identical."; else \
	    head -20 $$out/pc.diff; \
	    echo; echo "our trace across the first difference:"; \
	    n=$$(awk -F'[,acd]' '/^[0-9]/ { print $$1; exit }' $$out/pc.diff); \
	    sed -n "$$((n - 2)),$$((n + 2))p" $$out/ours.trace; \
	  fi

obj_dir/%: $(LIB_OBJS) obj_dir/tests/%.o
	@mkdir -p obj_dir
	clang++ $(CXXFLAGS) $^ -o $@

# The runner is not a test, so it gets its own rule; an explicit rule wins
# over the pattern above. This is the debug build, for gdb and sanitizers;
# to boot things, use the release or PGO build below.
obj_dir/machine: $(LIB_OBJS) obj_dir/tools/machine.o
	@mkdir -p obj_dir
	clang++ $(CXXFLAGS) $^ -o $@

# The optimized runner, built in its own object directory so its flags never
# mix with the debug objects. -O3 and link-time optimization together make it
# about 1.5x the speed of -O2 on a Linux boot: LTO lets Hart::step inline
# through the devices and Memory, which live in other files. -march=native
# measured no faster, and would tie the binary to this machine.
RELEASE_FLAGS ?= -O3 -flto
RELEASE_OBJS := $(LIB_SRC:%.cpp=obj_dir/release/%.o) obj_dir/release/tools/machine.o
# Included here, not with the others above: an include expands its list at
# once, and above this line RELEASE_OBJS is still empty, which left the
# release objects with no header dependencies at all.
-include $(RELEASE_OBJS:.o=.d)

obj_dir/release/%.o: %.cpp
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) $(RELEASE_FLAGS) -c -o $@ $<

obj_dir/release/machine: $(RELEASE_OBJS)
	$(CXX) $(CXXFLAGS) $(RELEASE_FLAGS) $^ -o $@

release: obj_dir/release/machine

# simulate with the same flags, for timing bare-metal programs
# (tools/zimt-overhead.py): the debug build's speed says little.
obj_dir/release/simulate: $(LIB_SRC:%.cpp=obj_dir/release/%.o) obj_dir/release/tests/simulate.o
	$(CXX) $(CXXFLAGS) $(RELEASE_FLAGS) $^ -o $@
-include obj_dir/release/tests/simulate.d

# The release build plus profile-guided optimization, trained on a Linux
# boot -- another 1.2x or so, since the profile tells the compiler which of
# execute()'s many paths are hot. Needs boot/Image and boot/fw_jump.bin; see
# tools/pgo.sh. Always rebuilt: the profile is only as current as the run.
pgo: obj_dir/riscvalhalla.dtb
	CXX="$(CXX)" CXXFLAGS_BASE="-std=c++20 -Isrc" RELEASE_FLAGS="$(RELEASE_FLAGS)" \
		tools/pgo.sh $(LIB_SRC) $(TOOL_SRC)

# Lockstep co-simulation against Spike (src/cosim.h): obj_dir/cosim/simulate
# and obj_dir/cosim/machine, the usual front ends built with --cosim, which
# checks every step against Spike's libriscv and stops at the first
# difference. Needs Spike installed under SPIKE (configure
# --prefix=$(SPIKE) in riscv-isa-sim, then make install). Optimized, in an
# object directory of its own; -DRVH_COSIM is what turns the option on.
SPIKE ?= $(HOME)/riscv/spike
COSIM_FLAGS := -O2 -DRVH_COSIM $(RECORD_FLAGS) -I$(SPIKE)/include
COSIM_SRC := $(LIB_SRC) src/cosim.cpp src/spikeref.cpp
COSIM_OBJS := $(COSIM_SRC:%.cpp=obj_dir/cosim/%.o)
COSIM_LIBS := -L$(SPIKE)/lib -Wl,-rpath,$(SPIKE)/lib -lriscv
-include $(COSIM_OBJS:.o=.d) obj_dir/cosim/tests/simulate.d obj_dir/cosim/tools/machine.d

obj_dir/cosim/%.o: %.cpp
	@test -f $(SPIKE)/include/riscv/processor.h || { echo "Spike not found under SPIKE=$(SPIKE)"; exit 1; }
	@mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) $(COSIM_FLAGS) -c -o $@ $<

obj_dir/cosim/simulate: $(COSIM_OBJS) obj_dir/cosim/tests/simulate.o
	$(CXX) $(CXXFLAGS) $(COSIM_FLAGS) $^ $(COSIM_LIBS) -o $@

obj_dir/cosim/machine: $(COSIM_OBJS) obj_dir/cosim/tools/machine.o
	$(CXX) $(CXXFLAGS) $(COSIM_FLAGS) $^ $(COSIM_LIBS) -o $@

.PHONY: cosim cosim-tests
cosim: obj_dir/cosim/simulate obj_dir/cosim/machine

# Both ISA suites with every step checked against Spike.
cosim-tests: obj_dir/cosim/simulate riscv-tests riscv-arch-test $(H_TESTS) $(ZIMT_TESTS) $(PMM_TESTS)
	for t in $(H_TESTS); do ./obj_dir/cosim/simulate --cosim $$t || exit 1; done
	for t in $(ZIMT_TESTS); do ./obj_dir/cosim/simulate --cosim $(ZIMT_SIM_ARGS) $$t || exit 1; done
	for t in $(PMM_TESTS); do ./obj_dir/cosim/simulate --cosim $$t || exit 1; done
	$(if $(HYP_HAVE),$(MAKE) cosim-hyp-tests)
	./obj_dir/cosim/simulate --cosim $(SIM_ARGS)

# The platform's device tree (dts/riscvalhalla.dts).
obj_dir/riscvalhalla.dtb: dts/riscvalhalla.dts
	@mkdir -p obj_dir
	dtc -I dts -O dtb -o $@ $<
# The same platform for a hart run with --zimt: the tree also names Zimt and
# Svatag, which is what Linux (linux/patches) goes by. Zimt stays out of the
# default tree as it is optional and a draft.
obj_dir/riscvalhalla-zimt.dtb: dts/riscvalhalla.dts
	@mkdir -p obj_dir
	sed -e 's/_zimop_/_zimop_zimt_/' -e 's/_svade_/_svade_svatag_/' \
	    -e 's/"zimop",/"zimop", "zimt",/' -e 's/"svade",/"svade", "svatag",/' $< \
	    | dtc -I dts -O dtb -o $@ -

dtb: obj_dir/riscvalhalla.dtb

# Boots FW (and KERNEL, if given) on the platform with the device tree:
#
#   make boot                                  # OpenSBI alone, to its banner
#   make boot KERNEL=path/to/Image
#   make boot MACHINE_ARGS="-v --steps-per-tick 5"
#
# FW defaults to OpenSBI's generic fw_jump.bin unpacked into boot/, which is
# gitignored. It runs the release build; MACHINE=obj_dir/pgo/machine runs
# the PGO build (after make pgo) and MACHINE=obj_dir/machine the debug one.
FW ?= boot/fw_jump.bin
ZIMT_FW ?= boot/fw_jump-zimt.bin
KASAN_FW ?= boot/fw_jump-kasan.bin
KASAN_KERNEL ?= boot/Image-kasan
KERNEL ?=
MACHINE_ARGS ?=
MACHINE ?= obj_dir/release/machine
boot: $(MACHINE) obj_dir/riscvalhalla.dtb
	./$(MACHINE) --dtb obj_dir/riscvalhalla.dtb $(if $(KERNEL),--kernel $(KERNEL)) $(MACHINE_ARGS) $(FW)
# The boot with memory tagging: --zimt, the tree that claims it, and the
# OpenSBI build that opens its CSRs to the kernel (linux/build-opensbi.sh).
boot-zimt: $(MACHINE) obj_dir/riscvalhalla-zimt.dtb
	./$(MACHINE) --zimt --dtb obj_dir/riscvalhalla-zimt.dtb $(if $(KERNEL),--kernel $(KERNEL)) $(MACHINE_ARGS) $(ZIMT_FW)
# The kernel's own memory tagged: hardware tag-based KASAN, whose KUnit
# tests run at boot (KASAN=1 linux/build.sh), on the OpenSBI build that
# also turns on S-mode tagging (KASAN=1 linux/build-opensbi.sh).
boot-kasan: $(MACHINE) obj_dir/riscvalhalla-zimt.dtb
	./$(MACHINE) --zimt --dtb obj_dir/riscvalhalla-zimt.dtb --kernel $(KASAN_KERNEL) $(MACHINE_ARGS) $(KASAN_FW)

clean:
	rm -rf obj_dir

lint:
	@echo "No RTL yet - nothing to lint."

# Directed tests of the H extension (tests/h), which neither suite has:
# bare-metal programs that report through tohost as a riscv-test does.
# (H_TESTS is set at the top, where the targets that need it can see it.)
obj_dir/h/%.elf: tests/h/%.S riscv-tests/env/p/link.ld
	@mkdir -p $(dir $@)
	$(RISCV_PREFIX)gcc -march=rv64gc_h -mabi=lp64 -nostdlib -nostartfiles \
		-Wl,--no-warn-rwx-segments -T riscv-tests/env/p/link.ld -o $@ $<

# riscv-hyp-tests, built from its own sources but with the Spike platform's
# HTIF stubs, at LOG_DETAIL so that a failing check is named. The cosim build
# swaps in tests/hyp/cosim_register.c, which leaves out hfence_test (see
# there). simulate serves its printf syscalls and gives it the 256 MiB its
# platform.h promises; tests/hyp/check.sh judges the output.
HYP_SRCS = $(addprefix $(HYP_DIR)/,main.c page_tables.c rvh_test.c interrupt_tests.c \
	translation_tests.c virtual_instruction.c hfence_tests.c wfi_tests.c tinst_tests.c \
	platform/spike/syscalls.c boot.S handlers.S)
HYP_CFLAGS = -D LOG_LEVEL=LOG_DETAIL -march=rv64imac_zicsr -mabi=lp64 -mcmodel=medany -O3 \
	-I$(HYP_DIR)/inc -I$(HYP_DIR)/platform/spike/inc -isystem $(HYP_LIBC_INCLUDE)
HYP_SIM_ARGS := --ram 256 --max-steps 300000000

obj_dir/hyp/linker.ld: $(HYP_DIR)/linker.ld
	@mkdir -p $(dir $@)
	$(RISCV_PREFIX)gcc $(HYP_CFLAGS) -E -P -x assembler-with-cpp $< > $@

obj_dir/hyp/rvh_test.elf: $(HYP_SRCS) $(HYP_DIR)/test_register.c obj_dir/hyp/linker.ld
	$(RISCV_PREFIX)gcc $(HYP_CFLAGS) -nostdlib -static -Wl,--no-warn-rwx-segments \
		-T obj_dir/hyp/linker.ld $(HYP_SRCS) $(HYP_DIR)/test_register.c -lgcc -o $@

obj_dir/hyp/rvh_test-cosim.elf: $(HYP_SRCS) tests/hyp/cosim_register.c obj_dir/hyp/linker.ld
	$(RISCV_PREFIX)gcc $(HYP_CFLAGS) -nostdlib -static -Wl,--no-warn-rwx-segments \
		-T obj_dir/hyp/linker.ld $(HYP_SRCS) tests/hyp/cosim_register.c -lgcc -o $@

hyp-tests: obj_dir/simulate obj_dir/hyp/rvh_test.elf
	tests/hyp/check.sh ./obj_dir/simulate $(HYP_SIM_ARGS) obj_dir/hyp/rvh_test.elf

cosim-hyp-tests: obj_dir/cosim/simulate obj_dir/hyp/rvh_test-cosim.elf
	tests/hyp/check.sh ./obj_dir/cosim/simulate --cosim $(HYP_SIM_ARGS) obj_dir/hyp/rvh_test-cosim.elf

.PHONY: hyp-tests cosim-hyp-tests
.PHONY: riscv-tests
riscv-tests:
	make -k -C riscv-tests/isa XLEN=64 RISCV_PREFIX=$(RISCV_PREFIX)

# riscv-arch-test tests are shaped by the DUT config they are generated
# against: they probe for whatever it claims to implement, and the reference
# signature they self-check against is compiled in. So they are built from
# config/riscvalhalla-rv64gc, which describes this hart, and only for the
# extensions it has.
#
# Despite the name, EXTENSIONS selects by DIRECTORY under riscv-arch-test/tests
# -- the generator globs "*/<name>/*" -- so these are test-group names, which is
# why Sv and ExceptionsSv sit beside extension names like Zba. A group still has
# to survive the config's own filter: its tests name the extensions they need,
# and riscvalhalla-rv64gc.yaml has to claim them. The privileged groups also
# need include_priv_tests in test_config.yaml, without which they are dropped
# whole -- which is what made Svinval a no-op here until now.
ARCH_TEST_CONFIG     := $(CURDIR)/config/riscvalhalla-rv64gc/test_config.yaml
ARCH_TEST_EXTENSIONS := I,M,F,D,Zcd,Zihpm,ZfaF,ZfaD,Zfhmin,ZfhminD,ExceptionsF,SmF,UF,ZicsrF,Zicsr,Zmmul,Zicntr,Zifencei,Zalrsc,Zaamo,Zba,Zbb,Zbs,Sv,Svbare,Svade,Svinval,Svpbmt,Svnapot,ExceptionsSv,Za64rs,Ssccptr,Sstvala,Sstvecd,Ssu64xl,Sscounterenw,Zicond,Zicbom,Zicbop,Zicboz,ExceptionsZicboS,ExceptionsZicboSm,ExceptionsZicboU,SvZicbo,Zimop,Zihintntl,Zihintpause,Zca,ExceptionsZc,Zcb,ZcbM,ZcbZba,ZcbZbb,Zcmop,ZawrsS,ZawrsSm,ZawrsU,InterruptsSstc,Zic64bZicboz,Smstateen,Ssstateen,PMPS,PMPSm,PMPU,PMPF,PMPZaamo,PMPZalrsc,PMPZca,PMPZicbo,SvPMP,SvPMPZicbo,SmV,SmVF,Vls8,Vls16,Vls32,Vls64,Vx8,Vx16,Vx32,Vx64,Zvbb8,Zvbb16,Zvbb32,Zvbb64,Zvkb8,Zvkb16,Zvkb32,Zvkb64,Zvfhmin,Sm,S,U,ExceptionsS,ExceptionsSm,ExceptionsU,ExceptionsZaamo,ExceptionsZalrsc,ExceptionsSvZaamo,ExceptionsSvZalrsc,InterruptsS,InterruptsSSm,InterruptsSm,InterruptsU,ZicntrS,ZicntrU,UV,Misalign,MisalignD,MisalignF,MisalignZca,ZihintntlZca

.PHONY: riscv-arch-test
riscv-arch-test:
	make -k -C riscv-arch-test elfs CONFIG_FILES=$(ARCH_TEST_CONFIG) \
		EXTENSIONS=$(ARCH_TEST_EXTENSIONS)

RVCC      := riscv64-elf-gcc
RVOBJCOPY := riscv64-elf-objcopy
RVFLAGS   := -march=rv64gc -mabi=lp64d

# Bare-metal Zimt programs (tests/zimt): a directed test and a benchmark of
# its tagging allocator, run in U-mode with M-mode's runtime around them.
ZIMT_CFLAGS = -march=rv64gc -mabi=lp64 -mcmodel=medany -O2 -ffreestanding -fno-builtin \
	-nostdlib -nostartfiles -static -Wl,--no-warn-rwx-segments -T tests/zimt/link.ld
ZIMT_RT = tests/zimt/crt.S tests/zimt/rt.c tests/zimt/tagalloc.c
obj_dir/zimt-elf/%.elf: tests/zimt/%.c $(ZIMT_RT) tests/zimt/rt.h tests/zimt/tagalloc.h tests/zimt/link.ld
	@mkdir -p $(dir $@)
	$(RISCV_PREFIX)gcc $(ZIMT_CFLAGS) -o $@ $(ZIMT_RT) $< -lgcc
# The benchmark's allocator with no tagging instructions at all: the
# baseline for what tagging adds to it (tools/zimt-overhead.py).
obj_dir/zimt-elf/zimt_bench_notag.elf: tests/zimt/zimt_bench.c $(ZIMT_RT) tests/zimt/rt.h tests/zimt/tagalloc.h tests/zimt/link.ld
	@mkdir -p $(dir $@)
	$(RISCV_PREFIX)gcc $(ZIMT_CFLAGS) -DZIMT_NOTAG -o $@ $(ZIMT_RT) $< -lgcc
# riscv-tests' benchmarks on the same runtime (tests/zimt/bmark), each run
# often enough to take a few million instructions. No FP: the runtime
# leaves mstatus.FS off, and the soft-float libgcc will not link at
# 0x80000000 (medlow), so spmv and mm are left out.
BMARK_DIR := riscv-tests/benchmarks
ZIMT_BMARKS := dhrystone median qsort rsort towers vvadd multiply memcpy
BMARK_REPS_dhrystone := 40
BMARK_REPS_median := 400
BMARK_REPS_qsort := 40
BMARK_REPS_rsort := 40
BMARK_REPS_towers := 400
BMARK_REPS_vvadd := 1000
BMARK_REPS_multiply := 100
BMARK_REPS_memcpy := 100
BMARK_CFLAGS = $(ZIMT_CFLAGS) -march=rv64imac_zicsr -std=gnu99 -fno-common -DPREALLOCATE=1 \
	-fpermissive -Wno-implicit-int -Wno-implicit-function-declaration -I tests/zimt/bmark
# The benchmark's own sources, main renamed bench_main, in one relocatable
# object (the runtime's crt.S calls the real main, in bmark.c).
.PRECIOUS: obj_dir/zimt-elf/bmark-%.o
obj_dir/zimt-elf/bmark-%.o: tests/zimt/bmark/encoding.h
	@mkdir -p $(dir $@)
	$(RISCV_PREFIX)gcc $(BMARK_CFLAGS) -Dmain=bench_main -I $(BMARK_DIR)/common -I $(BMARK_DIR)/$* \
	    -r -o $@ $(wildcard $(BMARK_DIR)/$*/*.c)
obj_dir/zimt-elf/bmark-%.elf: obj_dir/zimt-elf/bmark-%.o tests/zimt/bmark/bmark.c $(ZIMT_RT) tests/zimt/rt.h tests/zimt/link.ld
	$(RISCV_PREFIX)gcc $(BMARK_CFLAGS) -DBMARK_NAME='"$*"' -DBMARK_REPS=$(BMARK_REPS_$*) \
	    -o $@ $(ZIMT_RT) tests/zimt/bmark/bmark.c $< -lgcc
zimt-overhead: obj_dir/release/simulate obj_dir/zimt-elf/zimt_bench.elf obj_dir/zimt-elf/zimt_bench_notag.elf $(ZIMT_BMARKS:%=obj_dir/zimt-elf/bmark-%.elf)
	tools/zimt-overhead.py
zimt-tests: obj_dir/zimt obj_dir/simulate obj_dir/zimt-elf/zimt_test.elf
	./obj_dir/zimt
	./obj_dir/simulate $(ZIMT_SIM_ARGS) obj_dir/zimt-elf/zimt_test.elf
zimt-bench: obj_dir/simulate obj_dir/zimt-elf/zimt_bench.elf
	time ./obj_dir/simulate --ram 8 --max-steps 2000000000 obj_dir/zimt-elf/zimt_bench.elf
	time ./obj_dir/simulate $(ZIMT_SIM_ARGS) obj_dir/zimt-elf/zimt_bench.elf
cosim-zimt-tests: obj_dir/cosim/simulate obj_dir/zimt-elf/zimt_test.elf obj_dir/zimt-elf/zimt_bench.elf
	./obj_dir/cosim/simulate --cosim $(ZIMT_SIM_ARGS) obj_dir/zimt-elf/zimt_test.elf
	./obj_dir/cosim/simulate --cosim $(ZIMT_SIM_ARGS) obj_dir/zimt-elf/zimt_bench.elf
.PHONY: zimt-tests zimt-bench zimt-overhead cosim-zimt-tests

# Smnpm and Smmpm, bare metal (tests/pmm): M's and S's own masking.
obj_dir/pmm-elf/%.elf: tests/pmm/%.S tests/zimt/link.ld
	@mkdir -p $(dir $@)
	$(RISCV_PREFIX)gcc $(ZIMT_CFLAGS) -o $@ $<
pmm-tests: obj_dir/ssnpm obj_dir/simulate $(PMM_TESTS)
	./obj_dir/ssnpm
	for t in $(PMM_TESTS); do ./obj_dir/simulate $$t || exit 1; done
cosim-pmm-tests: obj_dir/cosim/simulate $(PMM_TESTS)
	for t in $(PMM_TESTS); do ./obj_dir/cosim/simulate --cosim $$t || exit 1; done
.PHONY: pmm-tests cosim-pmm-tests
