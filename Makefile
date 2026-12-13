LIB_SRC  := src/clint.cpp src/commit.cpp src/elf.cpp src/gdbstub.cpp src/net_backend.cpp src/platform.cpp src/plic.cpp src/rv64gc.cpp src/softfp.cpp src/uart.cpp src/vector.cpp src/virtio_blk.cpp src/virtio_net.cpp
TEST_SRC := tests/clint.cpp tests/failures.cpp tests/fpu.cpp tests/gdbstub.cpp tests/platform.cpp tests/plic.cpp tests/simulate.cpp tests/tlb.cpp tests/uart.cpp tests/virtio_blk.cpp tests/virtio_net.cpp tests/sstc.cpp tests/sscofpmf.cpp tests/ssnpm.cpp tests/stateen.cpp tests/svpbmt.cpp tests/svnapot.cpp tests/zic64b.cpp tests/zicbom.cpp tests/zicboz.cpp tests/zcb.cpp tests/zfa.cpp tests/zfhmin.cpp tests/zimt.cpp tests/legality.cpp tests/hypervisor.cpp
TOOL_SRC := tools/machine.cpp
LIB_OBJS  := $(LIB_SRC:%.cpp=obj_dir/%.o)
TEST_OBJS := $(TEST_SRC:%.cpp=obj_dir/%.o)
TOOL_OBJS := $(TOOL_SRC:%.cpp=obj_dir/%.o)

RISCV_PREFIX ?= riscv64-elf-
H_TESTS := obj_dir/h/hypervisor.elf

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

.PHONY: all check tests clean lint sim sail saildiff dtb boot release pgo rootfs kvm-image
all: obj_dir/failures obj_dir/machine obj_dir/riscvalhalla.dtb
-include $(LIB_OBJS:.o=.d) $(TEST_OBJS:.o=.d) $(TOOL_OBJS:.o=.d)

tests: obj_dir/clint obj_dir/gdbstub obj_dir/uart obj_dir/virtio_blk obj_dir/virtio_net obj_dir/plic obj_dir/tlb obj_dir/platform obj_dir/failures obj_dir/fpu obj_dir/sstc obj_dir/sscofpmf obj_dir/stateen obj_dir/ssnpm obj_dir/svpbmt obj_dir/svnapot obj_dir/zic64b obj_dir/zicbom obj_dir/zicboz obj_dir/zcb obj_dir/zfa obj_dir/zfhmin obj_dir/zimt obj_dir/legality obj_dir/pmp obj_dir/hypervisor obj_dir/simulate riscv-tests riscv-arch-test $(H_TESTS)
	./obj_dir/clint
	./obj_dir/uart
	./obj_dir/virtio_blk
	./obj_dir/virtio_net
	./obj_dir/plic
	./obj_dir/tlb
	./obj_dir/platform
	./obj_dir/failures
	./obj_dir/fpu
	./obj_dir/sstc
	./obj_dir/sscofpmf
	./obj_dir/stateen
	./obj_dir/ssnpm
	./obj_dir/svpbmt
	./obj_dir/svnapot
	./obj_dir/zicbom
	./obj_dir/zicboz
	./obj_dir/zic64b
	./obj_dir/zcb
	./obj_dir/zfa
	./obj_dir/zfhmin
	./obj_dir/zimt
	./obj_dir/legality
	./obj_dir/pmp
	./obj_dir/hypervisor
	./obj_dir/gdbstub
	$(if $(shell command -v $(VERILATOR)),$(MAKE) rtl-selftest)
	for t in $(H_TESTS); do ./obj_dir/simulate $$t || exit 1; done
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
cosim-tests: obj_dir/cosim/simulate riscv-tests riscv-arch-test $(H_TESTS)
	for t in $(H_TESTS); do ./obj_dir/cosim/simulate --cosim $$t || exit 1; done
	$(if $(HYP_HAVE),$(MAKE) cosim-hyp-tests)
	./obj_dir/cosim/simulate --cosim $(SIM_ARGS)

# The RTL hart (rtl/core.sv) under a Verilator testbench (rtl/tb/tb.cpp)
# that turns its RVFI records into Commits, so they go through the same
# Spike check and commit log as the interpreter's. The core's port contract
# is at the top of rtl/core.sv.
#
#   make lint                     verilator --lint-only -Wall over the RTL
#   make rtl                      obj_dir/rtl/core/sim
#   make rtl-sim <elf>            one ELF, checked against Spike when it is there
#   make rtl-tests                RTL_TESTS: riscv-tests (-p and -v), directed and random
#   make rtl-selftest             the harness's own check, on a stand-in core
#   make rtl-fpu-test             rtl/fpu.sv alone against Spike's softfloat (random cases)
#   make rtl-boot                 boot OpenSBI (and KERNEL=Image) on the RTL core
#   make rtl-system-tests         RTL_TESTS through the board cache and boot ROM
#   make rtl-system-boot          boot OpenSBI (and KERNEL=Image) on the system model
#   make rtl-fpga-parts-test      self-checking DRAM bridge and UART PHY testbench
#   make fpga-nexys               stage the Nexys A7-100T Vivado build
#   make bench                    CoreMark and Dhrystone on the RTL core and the system model
#   make bench-board [PORT=...]   the same on the Nexys A7
#
# Options go through RTL_SIM_ARGS, as SIM_ARGS does for simulate:
#   make rtl-sim RTL_SIM_ARGS="--wave obj_dir/rtl/add.fst" riscv-tests/isa/rv64ui-p-add
#
# RTL_SRC lists the core's files, packages first; add each new one here.
# When Spike is installed the testbench is built with --cosim (over the
# cosim objects); otherwise without it, and runs judge by tohost alone.
# RTL_COSIM_ISA narrows Spike to what the core has so far: widen it as
# extensions land, until it reaches the hart's full ISA.
VERILATOR ?= verilator
VERILATOR_ROOT ?= $(shell $(VERILATOR) --getenv VERILATOR_ROOT 2>/dev/null)
RTL_SRC := rtl/core_pkg.sv rtl/decode.sv rtl/alu.sv rtl/muldiv.sv rtl/fpu.sv rtl/regfile.sv rtl/fregfile.sv \
	rtl/rvc_expand.sv rtl/counters.sv rtl/pmp.sv rtl/csr.sv rtl/tlb.sv rtl/vregfile.sv rtl/vsimd.sv rtl/vpu.sv rtl/core.sv
# The platform devices and the SoC that puts them around the core: the top
# of the testbench's model.
RTL_DEV_SRC := rtl/clint.sv rtl/plic.sv rtl/uart.sv rtl/spi.sv rtl/eth.sv rtl/soc.sv
RTL_SRC += $(RTL_DEV_SRC)
# The board's memory system (the cache, the boot ROM) and the system that puts
# it under the SoC: the model of the board that rtl-system-* simulate.
RTL_MEM_SRC := rtl/mem/dsplit.sv rtl/mem/cache.sv rtl/mem/memsys.sv rtl/mem/system.sv
RTL_DEPS := $(wildcard rtl/*.sv rtl/*.svh)
# For rtl/fpga/place.sh.
.PHONY: print-rtl-src
print-rtl-src:
	@echo $(RTL_SRC)
VLINT_FLAGS := -Wall -Irtl
VERILATE_FLAGS := --cc --build -j 0 -Wall -Irtl --prefix Vcore --trace-fst -O3
# Verilator's FST writer needs lz4 (and zlib). Homebrew's prefix is not on
# Apple clang's default search path, so name it when brew has lz4.
LZ4_PREFIX ?= $(shell brew --prefix lz4 2>/dev/null)
ifneq ($(LZ4_PREFIX),)
VERILATE_FLAGS += -CFLAGS -I$(LZ4_PREFIX)/include
RTL_LZ4_LIBS := -L$(LZ4_PREFIX)/lib
endif
RTL_COSIM_ISA ?= rv64imafdcbvh_zicond_zicsr_zifencei_zicntr_zihpm_zicclsm_zca_zcb_zcd_svinval_svnapot_svpbmt_zfa_zfhmin_zvbb_zvkb_zvfhmin_zvkt_zicbom_zicboz_zicbop_zimop_zcmop_zawrs_zihintpause_zihintntl_sstc_sscofpmf_smstateen_ssnpm
RTL_COSIM_PRIV ?= MSU
HAVE_SPIKE := $(wildcard $(SPIKE)/include/riscv/processor.h)
ifneq ($(HAVE_SPIKE),)
RTL_LIB_OBJS := $(COSIM_OBJS)
RTL_FLAGS := $(COSIM_FLAGS)
RTL_LIBS := $(COSIM_LIBS)
RTL_COSIM := --cosim --cosim-isa $(RTL_COSIM_ISA) --cosim-priv $(RTL_COSIM_PRIV)
else
RTL_LIB_OBJS := $(LIB_OBJS)
RTL_FLAGS := $(RECORD_FLAGS)
RTL_LIBS :=
RTL_COSIM :=
endif
RTL_TB_FLAGS := -isystem $(VERILATOR_ROOT)/include -isystem $(VERILATOR_ROOT)/include/vltstd
RTL_AUDIT = $(patsubst tests/rtl/%.S,obj_dir/rtl/%.elf,$(wildcard tests/rtl/audit-*.S))
RTL_DIRECTED = obj_dir/rtl/traps.elf obj_dir/rtl/irq.elf obj_dir/rtl/vm.elf obj_dir/rtl/fp.elf \
	obj_dir/rtl/ext.elf obj_dir/rtl/vff-scalar.elf obj_dir/rtl/vff-page.elf obj_dir/rtl/vburst.elf $(RTL_AUDIT) \
	obj_dir/rtl/randops-$(RTL_RAND_SEED).elf obj_dir/rtl/randvm-$(RTL_RAND_SEED).elf \
	obj_dir/rtl/randvec-$(RTL_RAND_SEED).elf
RTL_TESTS ?= $(filter-out %.dump,$(wildcard $(addprefix riscv-tests/isa/, \
	rv64ui-p-* rv64um-p-* rv64ua-p-* rv64uc-p-* rv64uzba-p-* rv64uzbb-p-* rv64uzbs-p-* rv64uzicond-p-* \
	rv64uf-p-* rv64ud-p-* rv64uzfa-p-* rv64mi-p-* rv64si-p-* rv64ssvnapot-p-* \
	rv64ui-v-* rv64um-v-* rv64ua-v-* rv64uc-v-* rv64uf-v-* rv64ud-v-* rv64uzfa-v-* \
	rv64uzba-v-* rv64uzbb-v-* rv64uzbs-v-* rv64uzicond-v-* \
	hypervisor-p-2-stage_translation hypervisor-p-2-stage_translation_implicit_load_error \
	hypervisor-p-2-stage_translation_implicit_load_error_hs))) \
	$(H_TESTS) $(RTL_DIRECTED)
RTL_SIM_ARGS ?=

# One testbench per model: core is the real one; smoke and smoke-bug are
# rtl/tb/smoke_core.sv, the second built with SMOKE_BUG. Verilator builds
# each model into a library in its own directory, which the testbench links.
# $(1) name, $(2) top module, $(3) sources, $(4) extra Verilator flags.
define rtl_model
obj_dir/rtl/$(1)/Vcore__ALL.a: $(3) $(RTL_DEPS) $(6)
	@mkdir -p obj_dir/rtl/$(1)
	$$(VERILATOR) $$(VERILATE_FLAGS) $(4) -Mdir obj_dir/rtl/$(1) --top-module $(2) $(3)

obj_dir/rtl/$(1)/tb.o: rtl/tb/tb.cpp rtl/tb/sd_spi.h obj_dir/rtl/$(1)/Vcore__ALL.a
	$$(CXX) $$(CXXFLAGS) $$(RTL_FLAGS) $(5) -Iobj_dir/rtl/$(1) -Irtl/tb $$(RTL_TB_FLAGS) -c -o $$@ $$<

obj_dir/rtl/$(1)/sim: obj_dir/rtl/$(1)/tb.o $$(RTL_LIB_OBJS) obj_dir/rtl/$(1)/Vcore__ALL.a
	$$(CXX) $$(CXXFLAGS) $$(RTL_FLAGS) $$^ obj_dir/rtl/$(1)/libverilated.a $$(RTL_LIBS) $$(RTL_LZ4_LIBS) -llz4 -lz -pthread -o $$@
endef
$(eval $(call rtl_model,core,soc,$(RTL_SRC),))
$(eval $(call rtl_model,smoke,soc,rtl/tb/smoke_core.sv $(RTL_DEV_SRC),-DCORE_MODULE=smoke_core))
$(eval $(call rtl_model,smoke-bug,soc,rtl/tb/smoke_core.sv $(RTL_DEV_SRC),-DCORE_MODULE=smoke_core -DSMOKE_BUG))
RTL_ROM_HEX := -GROM_HEX='"obj_dir/rtl/bootrom.hex"'
$(eval $(call rtl_model,system,system,$(RTL_SRC) $(RTL_MEM_SRC),$(RTL_ROM_HEX),-DRTL_SYSTEM,obj_dir/rtl/bootrom.hex))
-include obj_dir/rtl/core/tb.d obj_dir/rtl/smoke/tb.d obj_dir/rtl/smoke-bug/tb.d obj_dir/rtl/system/tb.d

# The board's boot ROM (rtl/fpga/bootrom.S at 0x1000): a raw image for the
# testbench to give Spike, and the same as readmemh words for the RTL.
obj_dir/rtl/bootrom.elf: rtl/fpga/bootrom.S
	@mkdir -p obj_dir/rtl
	$(RISCV_PREFIX)gcc -march=rv64i_zicsr_zifencei -mabi=lp64 -nostdlib -nostartfiles -Ttext=0x1000 -o $@ $<
obj_dir/rtl/bootrom.bin: obj_dir/rtl/bootrom.elf
	$(RISCV_PREFIX)objcopy -O binary $< $@
obj_dir/rtl/bootrom.hex: obj_dir/rtl/bootrom.bin rtl/fpga/romhex.py
	python3 rtl/fpga/romhex.py $< 512 > $@


# Directed tests of the RTL (tests/rtl), bare-metal and reporting through
# tohost as a riscv-test does, and the random test tests/rtl/randops.py
# writes: RTL_RAND_SEED picks the program, RTL_RAND_COUNT its length.
# randvm-N is the same program generator's --vm form: S or U under Sv39.
RTL_RAND_SEED ?= 1
RTL_RAND_COUNT ?= 3000
RTL_TEST_CC = $(RISCV_PREFIX)gcc -march=rv64imafdcv_zba_zbb_zbs_zicond_zicsr_zifencei_zicntr_zihpm_zcb_zfa_zfhmin_zicbom_zicboz_zawrs -mabi=lp64 \
	-nostdlib -nostartfiles -Wl,--no-warn-rwx-segments -T riscv-tests/env/p/link.ld
obj_dir/rtl/%.elf: tests/rtl/%.S riscv-tests/env/p/link.ld
	@mkdir -p $(dir $@)
	$(RTL_TEST_CC) -o $@ $<
# The RVA23 audit's directed tests (tests/rtl/audit-*.S) share a header.
$(RTL_AUDIT): tests/rtl/audit.h
obj_dir/rtl/randops-%.S: tests/rtl/randops.py
	@mkdir -p $(dir $@)
	python3 tests/rtl/randops.py --seed $* --count $(RTL_RAND_COUNT) > $@
obj_dir/rtl/randvec-%.S: tests/rtl/randvec.py
	@mkdir -p $(dir $@)
	python3 tests/rtl/randvec.py --seed $* --count $(RTL_RAND_COUNT) > $@
obj_dir/rtl/randvec-%.elf: obj_dir/rtl/randvec-%.S riscv-tests/env/p/link.ld
	$(RTL_TEST_CC) -o $@ $<
# Kept, to read beside a divergence's report.
.PRECIOUS: obj_dir/rtl/randops-%.S obj_dir/rtl/randvec-%.S
obj_dir/rtl/randops-%.elf: obj_dir/rtl/randops-%.S riscv-tests/env/p/link.ld
	$(RTL_TEST_CC) -o $@ $<
obj_dir/rtl/randvm-%.S: tests/rtl/randops.py
	@mkdir -p $(dir $@)
	python3 tests/rtl/randops.py --vm --seed $* --count $(RTL_RAND_COUNT) > $@
.PRECIOUS: obj_dir/rtl/randvm-%.S
obj_dir/rtl/randvm-%.elf: obj_dir/rtl/randvm-%.S riscv-tests/env/p/link.ld
	$(RTL_TEST_CC) -o $@ $<

# The FPU on its own: rtl/tb/fpu_tb.cpp drives rtl/fpu.sv with random
# operands (weighted to zeros, infinities, NaNs, subnormals and the range's
# edges) and compares every result and flag with Spike's softfloat.
# RTL_FPU_ARGS: --count N, --seed N, --op NAME.
RTL_FPU_ARGS ?= --count 1000000
obj_dir/rtl/fpu/Vfpu__ALL.a: rtl/core_pkg.sv rtl/fpu.sv
	@mkdir -p obj_dir/rtl/fpu
	$(VERILATOR) --cc --build -j 0 -Wall -Wno-UNUSEDPARAM -Irtl --prefix Vfpu -O3 -Mdir obj_dir/rtl/fpu --top-module fpu \
		rtl/core_pkg.sv rtl/fpu.sv
obj_dir/rtl/fpu/fpu_test: rtl/tb/fpu_tb.cpp obj_dir/rtl/fpu/Vfpu__ALL.a
	$(CXX) $(CXXFLAGS) -O2 -Iobj_dir/rtl/fpu $(RTL_TB_FLAGS) -I$(SPIKE)/include/softfloat $< \
		obj_dir/rtl/fpu/Vfpu__ALL.a obj_dir/rtl/fpu/libverilated.a \
		-L$(SPIKE)/lib -Wl,-rpath,$(SPIKE)/lib -lsoftfloat -pthread -o $@
rtl-fpu-test: obj_dir/rtl/fpu/fpu_test
	./obj_dir/rtl/fpu/fpu_test $(RTL_FPU_ARGS)

.PHONY: rtl rtl-sim rtl-tests rtl-zimt-test rtl-arch-tests rtl-selftest rtl-fpu-test rtl-boot
rtl: obj_dir/rtl/core/sim

rtl-sim: obj_dir/rtl/core/sim
	./obj_dir/rtl/core/sim $(RTL_COSIM) $(RTL_SIM_ARGS) $(filter-out $@,$(MAKECMDGOALS))

rtl-tests: obj_dir/rtl/core/sim riscv-tests $(RTL_DIRECTED)
	./obj_dir/rtl/core/sim $(RTL_COSIM) $(RTL_SIM_ARGS) $(RTL_TESTS)

# Zimt is not in Spike yet, so run its bare-metal RTL test standalone on both
# the C++ simulator and the Verilator core.
rtl-zimt-test: obj_dir/rtl/core/sim obj_dir/simulate obj_dir/rtl/zimt.elf
	./obj_dir/simulate obj_dir/rtl/zimt.elf
	./obj_dir/rtl/core/sim -v $(RTL_SIM_ARGS) obj_dir/rtl/zimt.elf

# The whole arch suite (as `make riscv-arch-test` left it) on the RTL, an ELF
# per process, all cores at once: it prints only the failures and a count.
# It passes all but the 4 known Sm failures (see "Known failures"). Not in
# lockstep, for speed; RTL_SIM_ARGS="$(RTL_COSIM)" adds Spike.
RTL_ARCH_ELFS = riscv-arch-test/work/riscvalhalla-rv64gc/elfs
rtl-arch-tests: obj_dir/rtl/core/sim
	@find $(RTL_ARCH_ELFS) -name '*.elf' | sort | \
		xargs -P $$(getconf _NPROCESSORS_ONLN) -I{} sh -c './obj_dir/rtl/core/sim $(RTL_SIM_ARGS) {} 2>&1 | head -1' \
		> obj_dir/rtl/arch-tests.txt
	@grep -v ': PASS' obj_dir/rtl/arch-tests.txt || true
	@echo "rtl-arch-tests: $$(grep -c ': PASS' obj_dir/rtl/arch-tests.txt) of $$(wc -l < obj_dir/rtl/arch-tests.txt) passed"

# The stand-in core runs the smoke test, then again over a slow, stalling
# bus; with Spike, the broken build of it must be caught diverging.
rtl-selftest: obj_dir/rtl/smoke/sim obj_dir/rtl/smoke-bug/sim obj_dir/rtl/smoke.elf
	./obj_dir/rtl/smoke/sim $(RTL_COSIM) obj_dir/rtl/smoke.elf
	./obj_dir/rtl/smoke/sim $(RTL_COSIM) --mem-latency 4 --mem-stall 40 obj_dir/rtl/smoke.elf
	./obj_dir/rtl/smoke-bug/sim obj_dir/rtl/smoke.elf
ifneq ($(HAVE_SPIKE),)
	./obj_dir/rtl/smoke-bug/sim $(RTL_COSIM) obj_dir/rtl/smoke.elf | grep -q DIVERGED
	@echo "rtl-selftest: the broken stand-in core was caught diverging, as it should be"
endif

# The platform's device tree (dts/riscvalhalla.dts).
obj_dir/riscvalhalla.dtb: dts/riscvalhalla.dts
	@mkdir -p obj_dir
	dtc -I dts -O dtb -o $@ $<

dtb: obj_dir/riscvalhalla.dtb

rootfs:
	linux/build-rootfs.sh
# The KVM host kernel and its guest (KVM_IMAGE=1 linux/build.sh): boot/Image-kvm.
kvm-image:
	KVM_IMAGE=1 linux/build.sh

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
KERNEL ?=
DISK ?=
NET ?=
MACHINE_ARGS ?=
MACHINE ?= obj_dir/release/machine
boot: $(MACHINE) obj_dir/riscvalhalla.dtb
	./$(MACHINE) --dtb obj_dir/riscvalhalla.dtb $(if $(KERNEL),--kernel $(KERNEL)) $(if $(DISK),--disk $(DISK)) $(if $(NET),--net $(NET)) $(MACHINE_ARGS) $(FW)

# The same boot on the RTL core, with the RTL core's device tree
# (dts/riscvalhalla-rtl.dts, now the platform's own). RTL_BOOT_ARGS takes the
# testbench's options, such as --progress N, --profile, --cosim,
# --commit-log FILE or --wave FILE.fst.
#
#   make rtl-boot KERNEL=boot/Image
obj_dir/riscvalhalla-rtl.dtb: dts/riscvalhalla-rtl.dts
	@mkdir -p obj_dir
	dtc -I dts -O dtb -o $@ $<

RTL_BOOT_ARGS ?=
SD ?=
rtl-boot: obj_dir/rtl/core/sim obj_dir/riscvalhalla-rtl.dtb
	./obj_dir/rtl/core/sim --boot $(FW) --dtb obj_dir/riscvalhalla-rtl.dtb $(if $(KERNEL),--kernel $(KERNEL)) $(if $(SD),--sd $(SD)) $(if $(NET),--net $(NET)) $(RTL_BOOT_ARGS)

# The system model (rtl/mem/system.sv): the SoC over the board's memory
# system, started in the boot ROM, the testbench serving the cache's memory
# port. rtl-system-tests runs RTL_TESTS on it; rtl-system-boot boots as
# rtl-boot does, the device tree going through the boot ROM's loader.
RTL_SYSTEM_ARGS = --rom obj_dir/rtl/bootrom.bin

# The board's parts the system model does not reach: the DRAM bridge across
# two clocks against a model of LiteDRAM's native port, and the UART
# serializer looped back (rtl/tb/fpga_parts_tb.sv, self-checking).
FPGA_PARTS_SRC := rtl/mem/afifo.sv rtl/fpga/dram_bridge.sv rtl/fpga/uart_phy.sv rtl/spi.sv rtl/eth.sv rtl/tb/fpga_parts_tb.sv
obj_dir/rtl/fpga_parts/Vfpga_parts_tb: $(FPGA_PARTS_SRC)
	$(VERILATOR) --binary --timing -j 0 -Wno-fatal -Wno-WIDTH -Irtl -Mdir obj_dir/rtl/fpga_parts \
		--top-module fpga_parts_tb $(FPGA_PARTS_SRC)
.PHONY: rtl-fpga-parts-test
rtl-fpga-parts-test: obj_dir/rtl/fpga_parts/Vfpga_parts_tb
	./obj_dir/rtl/fpga_parts/Vfpga_parts_tb

# The Nexys A7 build (rtl/fpga/nexys_a7.sv), staged for Vivado: every source,
# the boot ROM and LiteDRAM's BIOS image in one directory with
# rtl/fpga/vivado/build.tcl, which a machine with Vivado runs there. The
# board's device tree is dts/nexys-a7.dts; tools/fpga-load.py loads it,
# OpenSBI and Linux through the boot ROM.
FPGA_NEXYS_DIR := obj_dir/fpga/nexys_a7
FPGA_NEXYS_SRC := $(RTL_SRC) $(RTL_MEM_SRC) rtl/mem/afifo.sv rtl/fpga/dram_bridge.sv rtl/fpga/uart_phy.sv \
	rtl/fpga/nexys_a7.sv rtl/fpga/litedram/litedram_core.v rtl/fpga/litedram/VexRiscv.v
.PHONY: fpga-nexys
fpga-nexys: obj_dir/rtl/bootrom.hex obj_dir/nexys-a7.dtb
	rm -rf $(FPGA_NEXYS_DIR)/src && mkdir -p $(FPGA_NEXYS_DIR)/src
	cp $(FPGA_NEXYS_SRC) $(FPGA_NEXYS_DIR)/src/
	printf '%s\n' $(addprefix src/,$(notdir $(FPGA_NEXYS_SRC))) > $(FPGA_NEXYS_DIR)/files.f
	cp obj_dir/rtl/bootrom.hex rtl/fpga/litedram/litedram_core_rom.init rtl/fpga/litedram/litedram_core_sram.init \
		rtl/fpga/nexys_a7.xdc rtl/fpga/vivado/build.tcl rtl/fpga/vivado/program.tcl \
		obj_dir/nexys-a7.dtb $(FPGA_NEXYS_DIR)/
	@echo "staged in $(FPGA_NEXYS_DIR): cd there and run vivado -mode batch -source build.tcl"
obj_dir/nexys-a7.dtb: dts/nexys-a7.dts dts/riscvalhalla-rtl.dts
	@mkdir -p obj_dir
	dtc -I dts -O dtb -o $@ $<
# traps.S expects nothing at 0x1000 (the boot ROM here) and RAM to end at
# 4 MiB (the cache serves all 128 MiB): it tests the bare testbench's map.
RTL_SYSTEM_TESTS = $(filter-out obj_dir/rtl/traps.elf,$(RTL_TESTS))
.PHONY: rtl-system rtl-system-tests rtl-system-boot
rtl-system: obj_dir/rtl/system/sim obj_dir/rtl/bootrom.bin
rtl-system-tests: rtl-system riscv-tests $(RTL_DIRECTED)
	./obj_dir/rtl/system/sim $(RTL_SYSTEM_ARGS) $(RTL_COSIM) $(RTL_SIM_ARGS) $(RTL_SYSTEM_TESTS)
rtl-system-boot: rtl-system obj_dir/riscvalhalla-rtl.dtb
	./obj_dir/rtl/system/sim $(RTL_SYSTEM_ARGS) --boot $(FW) --dtb obj_dir/riscvalhalla-rtl.dtb $(if $(KERNEL),--kernel $(KERNEL)) $(if $(SD),--sd $(SD)) $(if $(NET),--net $(NET)) $(RTL_BOOT_ARGS)

# CoreMark and Dhrystone, bare metal (bench/: EEMBC's CoreMark with our port,
# riscv-tests' Dhrystone, a small runtime with the UART, the finisher and
# tohost), one ELF for both the testbench and the board.
#
#   make bench                  on the RTL core with the ideal 1-cycle bus, and on
#                               the system model (the board's cache) at
#                               BENCH_MEM_LATENCY, which is about the board's DDR2
#   make bench-board [PORT=..]  on the Nexys A7 through its boot ROM (program the
#                               bitstream first; see AGENTS.md, "The board")
#
# The sim runs are short (10 CoreMark iterations, 2000 Dhrystone runs: CoreMark
# then reports only its 10 s rule as an error); the board's last about 16 s and
# 30 s. Each prints cycles a pass and the score per MHz; tools/bench.py is the
# runner and says how the scores are worked out.
BENCH_CC = $(RISCV_PREFIX)gcc
BENCH_CFLAGS = -march=rv64gc -mabi=lp64d -mcmodel=medany -static -O2 -ffast-math \
	-fno-common -fno-builtin-printf -fno-tree-loop-distribute-patterns -nostdlib -nostartfiles \
	-isystem bench/rt/include -Wl,--no-warn-rwx-segments
BENCH_RT = bench/rt/crt.S bench/rt/rt.c
BENCH_RT_DEPS = $(BENCH_RT) bench/rt/link.ld $(wildcard bench/rt/include/*.h)
COREMARK_SRC = $(wildcard bench/coremark/*.c)
DHRYSTONE_SRC = bench/dhrystone/dhrystone.c bench/dhrystone/dhrystone_main.c bench/rt/dhry_glue.c
BENCH_MEM_LATENCY ?= 20
BENCH_SIM = obj_dir/bench/coremark-10.elf obj_dir/bench/dhrystone-2000.elf
BENCH_BOARD = obj_dir/bench/coremark-1500.bin obj_dir/bench/dhrystone-2000000.bin
PORT ?= /dev/ttyUSB1
obj_dir/bench/coremark-%.elf: $(COREMARK_SRC) $(wildcard bench/coremark/*.h) $(BENCH_RT_DEPS)
	@mkdir -p $(dir $@)
	$(BENCH_CC) $(BENCH_CFLAGS) -Ibench/coremark -DITERATIONS=$* -DPERFORMANCE_RUN=1 \
		'-DCOMPILER_FLAGS="-O2 -march=rv64gc"' $(COREMARK_SRC) $(BENCH_RT) -T bench/rt/link.ld -o $@
obj_dir/bench/dhrystone-%.elf: $(DHRYSTONE_SRC) $(wildcard bench/dhrystone/*.h) $(BENCH_RT_DEPS)
	@mkdir -p $(dir $@)
	$(BENCH_CC) $(BENCH_CFLAGS) -std=gnu99 -Ibench/dhrystone -DNUMBER_OF_RUNS=$* \
		-Ddebug_printf=bench_dprintf -Dprintf=bench_printf \
		-Wno-implicit-int -Wno-implicit-function-declaration -Wno-return-type \
		$(DHRYSTONE_SRC) $(BENCH_RT) -T bench/rt/link.ld -o $@
obj_dir/bench/%.bin: obj_dir/bench/%.elf
	$(RISCV_PREFIX)objcopy -O binary $< $@
.PRECIOUS: obj_dir/bench/%.elf
.PHONY: bench bench-board
bench: obj_dir/rtl/core/sim rtl-system $(BENCH_SIM)
	python3 tools/bench.py sim "sim, ideal bus" ./obj_dir/rtl/core/sim -- $(BENCH_SIM)
	python3 tools/bench.py sim "sim, cache, $(BENCH_MEM_LATENCY)-cycle memory" ./obj_dir/rtl/system/sim \
		$(RTL_SYSTEM_ARGS) --mem-latency $(BENCH_MEM_LATENCY) -- $(BENCH_SIM)
bench-board: $(BENCH_BOARD)
	python3 tools/bench.py board $(PORT) $(BENCH_BOARD)

# The vector unit against scalar code (bench/vec/vbench.c): memcpy, strlen,
# strcmp, int32 saxpy and dot product, saturating u8 add, at 64 B, 4 KiB and
# 64 KiB, each checked and timed both ways. The same source is /vbench in
# linux/build.sh's initramfs, for Linux on the board.
#
#   make vbench                 on the RTL core (ideal bus) and the system model
#   make vbench-board [PORT=..] bare metal on the Nexys A7, as bench-board
obj_dir/bench/vbench.elf: bench/vec/vbench.c $(BENCH_RT_DEPS)
	@mkdir -p $(dir $@)
	$(BENCH_CC) $(subst -march=rv64gc,-march=rv64gcv,$(BENCH_CFLAGS)) -fno-tree-vectorize -Dprintf=bench_printf \
		bench/vec/vbench.c $(BENCH_RT) -T bench/rt/link.ld -o $@
.PHONY: vbench vbench-board
vbench: obj_dir/rtl/core/sim rtl-system obj_dir/bench/vbench.elf
	python3 tools/vbench.py sim "sim, ideal bus" ./obj_dir/rtl/core/sim -- obj_dir/bench/vbench.elf
	python3 tools/vbench.py sim "sim, cache, $(BENCH_MEM_LATENCY)-cycle memory" ./obj_dir/rtl/system/sim \
		$(RTL_SYSTEM_ARGS) --mem-latency $(BENCH_MEM_LATENCY) -- obj_dir/bench/vbench.elf
vbench-board: obj_dir/bench/vbench.bin
	python3 tools/vbench.py board $(PORT) obj_dir/bench/vbench.bin

clean:
	rm -rf obj_dir

lint:
	$(VERILATOR) --lint-only $(VLINT_FLAGS) --top-module soc $(RTL_SRC)
	$(VERILATOR) --lint-only $(VLINT_FLAGS) --top-module system $(RTL_SRC) $(RTL_MEM_SRC)
	$(VERILATOR) --lint-only $(VLINT_FLAGS) --top-module dram_bridge rtl/mem/afifo.sv rtl/fpga/dram_bridge.sv
	$(VERILATOR) --lint-only $(VLINT_FLAGS) --top-module uart_phy rtl/fpga/uart_phy.sv
	$(VERILATOR) --lint-only $(VLINT_FLAGS) --top-module smoke_core rtl/tb/smoke_core.sv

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

# The hypervisor tests on the Nexys A7 itself (tools/board-test.py), from the
# bitstream in $(FPGA_NEXYS_DIR), which each test loads again to reset the
# board: the H directed test, riscv-tests' hypervisor tests and one plain
# test, each a tohost image (tests/board/mkimage.py), then riscv-hyp-tests
# when it is there, built for the board's UART and 128 MiB (tests/hyp/board)
# and judged against the RTL's expected failures.
#   make board-tests BOARD_PORT=/dev/ttyUSB1
BOARD_PORT ?= /dev/ttyUSB1
BOARD_IMAGES = obj_dir/board/h-hypervisor.bin $(patsubst %,obj_dir/board/isa-%.bin,rv64ui-p-add \
	hypervisor-p-2-stage_translation hypervisor-p-2-stage_translation_implicit_load_error \
	hypervisor-p-2-stage_translation_implicit_load_error_hs)
BOARD_HYP_SRCS = $(filter-out %/syscalls.c %/page_tables.c,$(HYP_SRCS)) $(HYP_DIR)/test_register.c \
	obj_dir/board/page_tables.c tests/hyp/board/board.c
BOARD_HYP_CFLAGS := -D LOG_LEVEL=LOG_DETAIL -march=rv64imac_zicsr -mabi=lp64 -mcmodel=medany -O3 \
	-Itests/hyp/board -I$(HYP_DIR)/inc -isystem $(HYP_LIBC_INCLUDE)
obj_dir/board/h-%.bin: obj_dir/h/%.elf tests/board/mkimage.py tests/board/reporter.S
	@mkdir -p $(dir $@)
	RISCV_PREFIX=$(RISCV_PREFIX) tests/board/mkimage.py $< $@
obj_dir/board/isa-%.bin: riscv-tests/isa/% tests/board/mkimage.py tests/board/reporter.S
	@mkdir -p $(dir $@)
	RISCV_PREFIX=$(RISCV_PREFIX) tests/board/mkimage.py $< $@
# The suite insists on 256 MiB; the board has 128 (tests/hyp/board/platform.h).
obj_dir/board/page_tables.c: $(HYP_DIR)/page_tables.c
	@mkdir -p $(dir $@)
	sed 's/(MEM_SIZE < (0x10000000))/(MEM_SIZE < (0x08000000))/' $< > $@
obj_dir/board/linker.ld: $(HYP_DIR)/linker.ld tests/hyp/board/platform.h
	@mkdir -p $(dir $@)
	$(RISCV_PREFIX)gcc $(BOARD_HYP_CFLAGS) -E -P -x assembler-with-cpp $< > $@
obj_dir/board/rvh_test.bin: $(BOARD_HYP_SRCS) tests/hyp/board/platform.h obj_dir/board/linker.ld
	$(RISCV_PREFIX)gcc $(BOARD_HYP_CFLAGS) -nostdlib -static -Wl,--no-warn-rwx-segments \
		-T obj_dir/board/linker.ld $(BOARD_HYP_SRCS) -lgcc -o obj_dir/board/rvh_test.elf
	$(RISCV_PREFIX)objcopy -O binary obj_dir/board/rvh_test.elf $@
board-tests: $(BOARD_IMAGES) $(if $(HYP_HAVE),obj_dir/board/rvh_test.bin) obj_dir/nexys-a7.dtb
	tools/board-test.py $(BOARD_PORT) --program $(FPGA_NEXYS_DIR) $(BOARD_IMAGES) \
		$(if $(HYP_HAVE),obj_dir/board/rvh_test.bin)
	$(if $(HYP_HAVE),EXPECTED=tests/hyp/expected-failures-rtl tests/hyp/check.sh cat obj_dir/board/rvh_test.log)
.PHONY: board-tests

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
