RISCV_PREFIX ?= riscv64-elf-
BENCH_CC     ?= riscv64-unknown-elf-gcc
BENCH_SRC    := $(CURDIR)/riscv-tests/benchmarks
SIM_BIN      := target/debug/simulate
LINUX_BIN    := target/release/linux
RUN_BIN      := target/release/run
PROFILE_SECS ?= 5
PROFILER     ?= auto
PROFILE_OUT  ?= target/profile
# Where riscv-isa-sim is installed (its configure --prefix), for lockstep.
SPIKE        ?= $(HOME)/riscv/spike
LOCKSTEP_DIR := target/lockstep
# What `make linux`, the image targets and `make riscv-arch-test` build for:
# rva22, or rtl for what the RTL core has.
ISA          ?= rva22
ifeq ($(ISA),rva22)
LINUX_OUT    := target/linux
ARCH_CONFIG  := riscvalhalla-rv64gc
else ifeq ($(ISA),rtl)
LINUX_OUT    := target/linux/rtl
ARCH_CONFIG  := riscvalhalla-rtl
else
$(error ISA=$(ISA) is neither rva22 nor rtl)
endif

.PHONY: all tests send std-program card-tests card-image bench bench-cpu bench-elfs profile profile-cpu clean lint sim linux opensbi linux-kernel linux-initramfs linux-images linux-rtl run run-kernel sail saildiff lockstep lockstep-tests lockstep-bins riscv-tests riscv-arch-test rtl-lint rtl-formal rtl-tests rtl viewer viewer-linux viewer-tests viewer-os-tests viewer-kernel kernel kernel-simulated kernel-testers kernel-tests kernel-proofs kernel-verus kernel-net-tests kernel-entropy-tests kernel-ssh-tests kernel-ssh-rtl-tests ip-tests fs-tests fs-image rtl-tests-spike rtl-fpu-test rtl-ethernet-test soc-sim soc-cycles soc-tests soc-sd-tests soc-smp-tests soc-net-tests debug-tests gdb-tests fpga fpga-program fpga-run fpga-reset fpga-tests netboot netboot-linux board-images board-linux board-console sd-image soc-linux board-bench board-speed soc-bench

all:
	cargo build

tests: riscv-tests riscv-arch-test
	cargo test

bench: bench-cpu

bench-cpu: bench-elfs
	@cargo bench --quiet --bench simulator -- cpu

profile: profile-cpu

profile-cpu: bench-elfs
	@scripts/profile.sh --profiler "$(PROFILER)" --secs "$(PROFILE_SECS)" --out "$(PROFILE_OUT)" --bench $(or $(PROFILE_BENCH),cpu)

# The Berkeley benchmarks need C headers but supply their own runtime.
# Preserve the declaration order of tohost and fromhost in common/syscalls.c.
bench-elfs:
	@mkdir -p target/bench
	@$(MAKE) -s -C target/bench -f $(BENCH_SRC)/Makefile src_dir=$(BENCH_SRC) \
		RISCV_GCC="$(BENCH_CC) -fno-toplevel-reorder" \
		RISCV_LINK_OPTS="-static -nostdlib -nostartfiles -T $(BENCH_SRC)/common/test.ld" \
		qsort.riscv mm.riscv

# Options go through SIM_ARGS, since make claims anything starting with a dash
# for itself: make sim SIM_ARGS=--trace riscv-tests/isa/rv64ui-p-add
sim: riscv-tests riscv-arch-test
	@cargo build --quiet --bin simulate
	./$(SIM_BIN) $(SIM_ARGS) $(filter-out $@,$(MAKECMDGOALS))

opensbi:
	@ISA=$(ISA) scripts/build-linux.sh opensbi

linux-kernel:
	@ISA=$(ISA) SMP=$(SMP) scripts/build-linux.sh kernel

linux-initramfs:
	@ISA=$(ISA) scripts/build-linux.sh initramfs

linux-images: opensbi linux-kernel linux-initramfs

linux: linux-images
	@cargo build --quiet --release --bin linux
	./$(LINUX_BIN) --isa $(ISA) $(LINUX_ARGS) $(LINUX_OUT)/fw_jump.bin $(LINUX_OUT)/Image $(LINUX_OUT)/initramfs.cpio.gz

# The RTL core's images on the SystemVerilog core in rtl/. It takes minutes, so
# script the console with LINUX_ARGS='--input "..."' if you will not wait.
#
# HARTS is how many cores there are, here and in all the targets below that take it. With
# more than one the kernel is one built for several harts.
HARTS ?= 2
LINUX_SMP = $(if $(filter-out 1,$(HARTS)),1)
linux-rtl:
	@$(MAKE) linux-images ISA=rtl SMP=$(LINUX_SMP)
	@cargo build --quiet --release --features rtl --bin linux
	./$(LINUX_BIN) --rtl --harts $(HARTS) $(LINUX_ARGS) $(addprefix target/linux/rtl/,\
		fw_jump.bin Image$(if $(LINUX_SMP),-smp) initramfs.cpio.gz)

# Runs a program with its serial line on this terminal, until Ctrl-A x:
#
#   make run ELF=target/kernel.elf
#
# RUN_ARGS takes its options, such as --rtl, which runs it on the SystemVerilog core.
run-kernel: ISA := rtl
run-kernel: ELF := target/kernel-simulated.elf
run-kernel: kernel-simulated
run run-kernel:
	@cargo build --quiet --release $(if $(filter --rtl,$(RUN_ARGS)),--features rtl) --bin run
	./$(RUN_BIN) --isa $(ISA) --harts $(HARTS) $(if $(CARD),--card $(CARD)) $(RUN_ARGS) $(ELF)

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
# cargo run --bin simulate -- --trace: make sail TRACE=True riscv-tests/isa/rv64ui-p-add
ifeq ($(TRACE),True)
SAIL_TRACE_ARGS := --trace-instr
endif

sail: riscv-tests riscv-arch-test
	sail_riscv_sim --config $(CURDIR)/config/riscvalhalla-rv64gc/sail.json $(SAIL_TRACE_ARGS) $(SAIL_ARGS) $(call sail_target,$(filter-out $@,$(MAKECMDGOALS)))

# Diffs our PC stream against sail's on the same ELF and names the step where
# they part company, for a failure whose own diagnostics do not localize it:
#
#   make saildiff riscv-arch-test/work/riscvalhalla-rv64gc/elfs/rv64i/I/I-add-00.elf
#
# Only the PCs are compared. Both traces and the diff are left in
# target/saildiff for a closer look.
# The trace window is cut from ours.trace, one line further down than the
# line the diff names, since that file carries a header row and ours.pc does
# not -- so the divergence lands third of the five lines printed.
#
# Both simulators are expected to exit non-zero here -- a test worth diffing is
# a test that fails -- so neither status gates the diff.
saildiff: riscv-tests riscv-arch-test
	@cargo build --quiet --bin simulate
	@mkdir -p target/saildiff
	@elf=$(call sail_target,$(filter-out $@,$(MAKECMDGOALS))); out=target/saildiff; \
	  ./$(SIM_BIN) --trace $(SIM_ARGS) $$elf > $$out/ours.trace 2>&1 || true; \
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

# Runs an ELF with every step repeated on Spike, and stops at the first step
# where the two differ:
#
#   make lockstep riscv-tests/isa/rv64ui-p-add
#
# The binaries are kept apart from the usual ones, which are built without
# Spike. To check a boot: target/lockstep/release/linux --lockstep spike ...
LOCKSTEP_CARGO := SPIKE="$(SPIKE)" CARGO_TARGET_DIR=$(LOCKSTEP_DIR) cargo

lockstep-bins:
	@$(LOCKSTEP_CARGO) build --quiet --release --features spike --bins

lockstep: lockstep-bins
	./$(LOCKSTEP_DIR)/release/simulate --lockstep spike $(SIM_ARGS) $(filter-out $@,$(MAKECMDGOALS))

# Both ISA suites in lockstep, and the checker's own tests.
lockstep-tests: riscv-tests riscv-arch-test
	$(LOCKSTEP_CARGO) test --release --features spike --lib --test lockstep

clean:
	cargo clean

lint:
	cargo clippy --all-targets

# The core's sources, and those of the design around it. The package comes first.
CORE_SRC := rtl/riscv_pkg.sv $(filter-out rtl/riscv_pkg.sv,$(wildcard rtl/*.sv))
SOC_SRC  := $(CORE_SRC) $(wildcard rtl/soc/*.sv)

rtl-lint:
	for harts in 1 2 3; do \
		verilator --lint-only -Wall --top-module tb_top -GHARTS=$$harts \
			$(CORE_SRC) rtl/tb/tb_top.sv || exit 1; \
		verilator --lint-only -Wall --top-module tb_top -GHARTS=$$harts \
			$(CORE_SRC) rtl/tb/tb_top.sv rtl/tb/cycles.sv rtl/tb/probe.sv \
			rtl/tb/contents.sv rtl/tb/lines.sv || exit 1; \
	done
	for harts in 1 2; do \
		verilator --lint-only -Wall --top-module soc -GHARTS=$$harts $(SOC_SRC) || exit 1; \
	done

# Proves that the caches of two cores are coherent; see formal/caches/check.py.
rtl-formal:
	python3 formal/caches/check.py $(FORMAL_ARGS)

# Runs one ELF on the SystemVerilog core. RTL_ARGS takes the options of the
# `rtl` binary, such as --commits or --vcd <file>.
rtl:
	cargo run --release --features rtl --bin rtl -- $(RTL_ARGS) $(filter-out $@,$(MAKECMDGOALS))

# The ISA tests and random programs that the core can run, in lockstep with the
# simulator, then with Spike.
rtl-tests: riscv-tests
	cargo test --release --features rtl --test rtl --test coherence --test handover

# The desktop viewer of the core's pipeline. VIEWER_ARGS takes its options, such as
# --check, and ELF= the program.
viewer:
	cd viewer && cargo run --release -- --harts $(HARTS) $(VIEWER_ARGS) $(abspath $(ELF))

# Linux in the viewer, from the shell's prompt on, or with VIEWER_ARGS='--from start_kernel'
# from a function of the kernel or OpenSBI. The simulator gets there in seconds.
viewer-linux:
	@$(MAKE) linux-images ISA=rtl SMP=$(LINUX_SMP)
	cd viewer && cargo run --release -- --harts $(HARTS) --linux \
		$(addprefix --symbols $(CURDIR)/target/linux/rtl/build/,\
		kernel$(if $(LINUX_SMP),-smp)/vmlinux opensbi/platform/generic/firmware/fw_jump.elf) \
		$(VIEWER_ARGS) $(addprefix $(CURDIR)/target/linux/rtl/,\
		fw_jump.bin Image$(if $(LINUX_SMP),-smp) initramfs.cpio.gz)

include mk/kernel.mk

# Up here, as a rule only depends on what has been defined before it.
SOC_DIR := target/soc
SOC_SMP_SIM := $(SOC_DIR)/sim2/Vsoc

# The network server, in the simulation of the whole design, which boots each kernel from a network
# that then tests it.
kernel-net-tests: $(SOC_SMP_SIM) $(KERNEL_NET_TESTERS) target/kernel-net-login.elf \
		target/kernel-echo.elf
	tests/soc/kernel_net_test.py $(NET_TEST_ARGS) $(SOC_SMP_SIM) target

# The entropy server, there too, with ring oscillators that are good, stuck or repeat a pattern. The
# kernel boots from an SD card.
kernel-entropy-tests: $(SOC_SMP_SIM) $(KERNEL_ENTROPY)
	$(RISCV_PREFIX)objcopy -O binary $(KERNEL_ENTROPY) target/kernel-entropy.bin
	tools/sdimage.py --mib 64 target/kernel-entropy.img target/kernel-entropy.bin@0x80000000
	tests/soc/entropy_test.py $(SOC_SMP_SIM) target/kernel-entropy.img

# The SSH server, with the clients of OpenSSH and QEMU's network: in the Rust simulator by
# default (fast), or on the RTL SoC with `kernel-ssh-rtl-tests` (minutes).
kernel-ssh-tests: $(KERNEL_SSH) fs-image std-tests
	cargo build --release --bin run
	$(RISCV_PREFIX)objcopy -O binary $(KERNEL_SSH) target/kernel-ssh.bin
	tools/sdimage.py --mib 64 target/kernel-ssh.img target/kernel-ssh.bin@0x80000000
	tests/soc/ssh_test.py target/release/run target/kernel-ssh.img $(SSH_TEST_KEY) --elf $(KERNEL_SSH) $(SSH_TEST_ARGS)

kernel-ssh-rtl-tests: $(SOC_SMP_SIM) $(KERNEL_SSH) fs-image std-tests
	$(RISCV_PREFIX)objcopy -O binary $(KERNEL_SSH) target/kernel-ssh.bin
	tools/sdimage.py --mib 64 target/kernel-ssh.img target/kernel-ssh.bin@0x80000000
	tests/soc/ssh_test.py $(SOC_SMP_SIM) target/kernel-ssh.img $(SSH_TEST_KEY) $(SSH_TEST_ARGS)

viewer-os-tests: kernel-simulated target/kernel-heap.elf
	cd viewer && cargo test --release --lib os::tests -- --ignored
	cd viewer && cargo test --release --test ui inspects_the_microkernel -- --ignored

# The probe against the core, the viewer's window without a screen, and its disassembler
# against binutils. The assembly and C targets exercise source steps and locals.
DEBUG_TARGET := target/debug-target.elf
LOCALS_TARGET := target/debug-locals.elf
viewer-tests: riscv-tests $(DEBUG_TARGET) $(LOCALS_TARGET)
	cargo test --release --features probe --test probe
	cd viewer && VIEWER_DEBUG_ELF=$(CURDIR)/$(DEBUG_TARGET) VIEWER_LOCALS_ELF=$(CURDIR)/$(LOCALS_TARGET) \
		OBJDUMP=$(RISCV_PREFIX)objdump \
		DISASM_ELFS="$(addprefix $(CURDIR)/,$(filter-out %.dump,\
		$(wildcard $(foreach suite,$(DISASM_SUITES),riscv-tests/isa/$(suite)-p-*))))" cargo test --release
DISASM_SUITES := $(addprefix rv64,ui um ua uc uf ud uzba uzbb uzbs uzicond uzfa mi si mzicbo ssvnapot)

rtl-tests-spike: riscv-tests
	RTL_REFERENCE=spike $(LOCKSTEP_CARGO) test --release --features rtl,spike --test rtl

# The floating-point unit alone, against the SoftFloat that comes with Spike:
#
#   make rtl-fpu-test FPU_ARGS='<cases> <seed>'
FPU_DIR  := target/fpu
FPU_ARGS ?=
$(FPU_DIR)/Vfpu: rtl/riscv_pkg.sv rtl/fpu.sv rtl/fpu_divider.sv rtl/fpu_misc.sv rtl/tb/fpu_tb.cpp
	verilator --cc --exe --build -j 0 -O3 -Wall -Wno-UNUSEDPARAM --top-module fpu --Mdir $(@D) \
		-CFLAGS "-O2 -std=c++20 -I$(SPIKE)/include/softfloat" \
		-LDFLAGS "-L$(SPIKE)/lib -Wl,-rpath,$(SPIKE)/lib -lsoftfloat" \
		$(filter %.sv,$^) $(CURDIR)/rtl/tb/fpu_tb.cpp

rtl-fpu-test: $(FPU_DIR)/Vfpu
	$< $(FPU_ARGS)

# The Ethernet controller alone, with random traffic:
#
#   make rtl-ethernet-test ETHERNET_ARGS='<rounds> <seed>'
ETHERNET_DIR  := target/ethernet
ETHERNET_ARGS ?=
$(ETHERNET_DIR)/Vethernet: $(addprefix rtl/soc/,afifo.sv rmii.sv ethernet.sv) rtl/tb/ethernet_tb.cpp rtl/tb/ethernet_phy.h
	verilator --cc --exe --build -j 0 -O3 -Wall --top-module ethernet --Mdir $(@D) \
		-CFLAGS "-O2 -std=c++20" $(filter %.sv,$^) $(CURDIR)/rtl/tb/ethernet_tb.cpp

rtl-ethernet-test: $(ETHERNET_DIR)/Vethernet
	$< $(ETHERNET_ARGS)

# The core with its boot ROM, devices and RAM (rtl/soc), as on the board, simulated
# from the serial line in. It has more RAM than the board: the riscv-tests that use
# virtual memory need 2 MiB.
SOC_SIM      := $(SOC_DIR)/sim/Vsoc
SOC_CC       := $(RISCV_PREFIX)gcc -march=rv64imac_zicsr_zifencei -mabi=lp64 -mcmodel=medany \
	-nostdlib -nostartfiles -ffreestanding -static -Wl,--no-warn-rwx-segments
# For two cores.
SOC_SMP_PROGRAMS := $(SOC_DIR)/smp.elf $(SOC_DIR)/tags.elf
SOC_PROGRAMS := $(SOC_DIR)/devices.elf $(SOC_DIR)/ethernet.elf $(SOC_DIR)/hello.elf
# The riscv-tests that the core can run; those left out are as in build.rs. Set
# RISCV_TESTS_ISA to use tests built elsewhere.
RISCV_TESTS_ISA ?= riscv-tests/isa
soc_tests     = $(filter-out %.dump %/rv64mi-p-breakpoint %/rv64mi-p-pmpaddr,$(wildcard \
	$(addprefix $(RISCV_TESTS_ISA)/,$(addsuffix -*,$(1)))))
SOC_TESTS     = $(call soc_tests,rv64ui-p rv64um-p rv64ua-p rv64uf-p rv64ud-p rv64uc-p rv64mi-p rv64si-p \
	rv64uzba-p rv64uzbb-p rv64uzbs-p rv64uzicond-p rv64mzicbo-p)
SOC_VM_TESTS  = $(call soc_tests,rv64ui-v rv64um-v rv64ua-v rv64uf-v rv64ud-v rv64uc-v \
	rv64uzba-v rv64uzbb-v rv64uzbs-v rv64uzicond-v)

BOOTROM_SRC := rtl/fpga/bootrom.S rtl/fpga/sdboot.c rtl/fpga/netboot.c
# The linker must not address anything from gp, which nobody sets, but may shorten calls.
$(SOC_DIR)/bootrom.hex: $(BOOTROM_SRC) rtl/fpga/boot.h rtl/fpga/romhex.py
	@mkdir -p $(@D)
	$(RISCV_PREFIX)gcc -march=rv64imac_zicsr_zifencei -mabi=lp64 -mcmodel=medany -Os -mtune=size -Wall \
		-msave-restore -msmall-data-limit=0 -mno-strict-align -ffreestanding -fno-builtin -nostdlib -nostartfiles \
		-Wl,--no-relax-gp,-N,--no-warn-rwx-segments,-Ttext=0x1000 \
		-o $(@D)/bootrom.elf $(BOOTROM_SRC) -lgcc
	$(RISCV_PREFIX)objcopy -O binary -R .eh_frame $(@D)/bootrom.elf $(@D)/bootrom.bin
	python3 rtl/fpga/romhex.py $(@D)/bootrom.bin > $@.new
	@if cmp -s $@.new $@; then rm $@.new; else mv $@.new $@; fi

$(SOC_DIR)/%.elf: tests/soc/%.c tests/soc/start.S tests/soc/link.ld tests/soc/soc.h
	@mkdir -p $(@D)
	$(SOC_CC) -O2 -Wall -T tests/soc/link.ld -o $@ tests/soc/start.S $<

# The memory test for a simulation: 4 KiB in each MiB or so.
$(SOC_DIR)/memory-short.elf: tests/soc/memory.c tests/soc/start.S tests/soc/link.ld tests/soc/soc.h
	@mkdir -p $(@D)
	$(SOC_CC) -O2 -Wall -DSTRIDE=0x101000 -T tests/soc/link.ld -o $@ tests/soc/start.S $<

$(SOC_SIM): $(SOC_SRC) rtl/tb/soc_sim.cpp $(wildcard rtl/tb/*_model.h rtl/tb/*_phy.h rtl/tb/sd_card.h rtl/tb/jtag.h) $(SOC_DIR)/bootrom.hex
	verilator --cc --exe --build -j 0 -O3 --trace -Wno-fatal --top-module soc \
		-GBOOT_ROM='"$(CURDIR)/$(SOC_DIR)/bootrom.hex"' \
		-CFLAGS "-O2 -std=c++20" --Mdir $(@D) $(SOC_SRC) $(CURDIR)/rtl/tb/soc_sim.cpp

soc-sim: $(SOC_SIM)

# The same with cycles.sv in the core, which says where its cycles go. Use it in place of
# $(SOC_SIM), with CYCLES_OUT naming a file for the tables. One core only.
CYCLES_SIM := $(SOC_DIR)/cycles/Vsoc
$(CYCLES_SIM): $(SOC_SRC) $(wildcard rtl/tb/cycles.*) rtl/tb/soc_sim.cpp $(wildcard rtl/tb/*_model.h rtl/tb/*_phy.h rtl/tb/sd_card.h rtl/tb/jtag.h) $(SOC_DIR)/bootrom.hex
	verilator --cc --exe --build -j 0 -O3 --trace -Wno-fatal --top-module soc \
		-GBOOT_ROM='"$(CURDIR)/$(SOC_DIR)/bootrom.hex"' \
		-CFLAGS "-O2 -std=c++20 -I$(CURDIR)/rtl/tb" --Mdir $(@D) $(SOC_SRC) $(CURDIR)/rtl/tb/cycles.sv \
		$(CURDIR)/rtl/tb/cycles.cpp $(CURDIR)/rtl/tb/soc_sim.cpp

soc-cycles: $(CYCLES_SIM)

# What other pipelines would make of a trace from it (CYCLES_TRACE).
target/pipeline_model: tools/pipeline_model.cpp rtl/tb/cycles.h
	@mkdir -p $(@D)
	$(CXX) -O2 -std=c++20 -Wall -pthread -o $@ $<

# The program that checks the SD card has to have one.
$(SOC_DIR)/blank-card.img:
	@mkdir -p $(@D)
	python3 -c 'open("$@", "wb").truncate(64 << 20)'

# One to boot from, and one like it with a byte wrong.
$(SOC_DIR)/hello-card.img: $(SOC_DIR)/hello.elf tools/sdimage.py
	$(RISCV_PREFIX)objcopy -O binary $< $(@D)/hello.bin
	tools/sdimage.py --mib 64 $@ $(@D)/hello.bin@0x80000000

$(SOC_DIR)/bad-card.img: $(SOC_DIR)/hello-card.img
	python3 -c 'data = bytearray(open("$<", "rb").read()); data[2049 * 512 + 40] ^= 1; open("$@", "wb").write(data)'

# The last has a program over the serial line take the ROM from a card that boots.
soc-sd-tests: $(SOC_SIM) $(SOC_DIR)/sdcard.elf $(addprefix $(SOC_DIR)/,blank-card.img hello-card.img bad-card.img)
	tools/board.py --timeout 300 --sim "$(SOC_SIM) --sd $(SOC_DIR)/blank-card.img" test $(SOC_DIR)/sdcard.elf
	tools/board.py --timeout 60 --sim "$(SOC_SIM) --sd $(SOC_DIR)/hello-card.img" --until 'primes below' console
	tools/board.py --timeout 60 --sim "$(SOC_SIM) --sd $(SOC_DIR)/bad-card.img" --until 'image is damaged' console
	tools/board.py --timeout 60 --sim "$(SOC_SIM) --sd $(SOC_DIR)/hello-card.img" test $(SOC_DIR)/sdcard.elf

# The same program with the controller and the card of the simulator.
$(SOC_DIR)/sdcard-simulator.elf: tests/soc/sdcard.c tests/soc/start.S tests/soc/link.ld tests/soc/soc.h
	@mkdir -p $(@D)
	$(SOC_CC) -O2 -Wall -DSIMULATOR -T tests/soc/link.ld -o $@ tests/soc/start.S $<

card-tests: $(SOC_DIR)/sdcard-simulator.elf $(SOC_DIR)/blank-card.img
	cargo build --quiet --release --bin run
	target/release/run --isa rtl --card $(SOC_DIR)/blank-card.img --max-steps 100000000 --until 'all checks passed' $<

soc-tests: soc-sd-tests $(SOC_SIM) $(SOC_PROGRAMS) $(SOC_DIR)/memory-short.elf
	tools/board.py --timeout 300 --sim $(SOC_SIM) test $(SOC_PROGRAMS) $(SOC_DIR)/memory-short.elf $(SOC_TESTS) $(SOC_VM_TESTS)

# Two cores: a program for both, with the devices' second set of registers, then the
# tests for one core, which the second sits out.
$(SOC_SMP_SIM): $(SOC_SRC) rtl/tb/soc_sim.cpp $(wildcard rtl/tb/*_model.h rtl/tb/*_phy.h rtl/tb/sd_card.h rtl/tb/jtag.h) $(SOC_DIR)/bootrom.hex
	verilator --cc --exe --build -j 0 -O3 --trace -Wno-fatal --top-module soc -GHARTS=2 \
		-GBOOT_ROM='"$(CURDIR)/$(SOC_DIR)/bootrom.hex"' \
		-CFLAGS "-O2 -std=c++20" --Mdir $(@D) $(SOC_SRC) $(CURDIR)/rtl/tb/soc_sim.cpp

soc-smp-tests: $(SOC_SMP_SIM) $(SOC_PROGRAMS) $(SOC_DIR)/memory-short.elf $(SOC_SMP_PROGRAMS)
	tools/board.py --timeout 300 --sim $(SOC_SMP_SIM) test $(SOC_SMP_PROGRAMS) $(SOC_PROGRAMS) \
		$(SOC_DIR)/memory-short.elf $(SOC_TESTS) $(SOC_VM_TESTS)

# Booting over a network that loses some of what it carries. NET_TEST_ARGS='--seeds 20' for more.
soc-net-tests: $(SOC_SMP_SIM) $(SOC_DIR)/hello.elf
	tests/soc/netboot_test.py $(NET_TEST_ARGS) $(SOC_SMP_SIM) $(SOC_DIR)/hello.elf

# The program for two cores as tests/rtl.rs has it, so that `cargo test` needs no
# RISC-V compiler. Rebuild it after a change to the source.
tests/support/smp.bin: tests/soc/smp.c tests/soc/start.S tests/soc/link.ld tests/soc/soc.h
	$(MAKE) $(SOC_DIR)/smp.elf
	$(RISCV_PREFIX)objcopy -O binary $(SOC_DIR)/smp.elf $@

tests/support/zkt.bin tests/support/tlb.bin tests/support/disk.bin: tests/support/%.bin: tests/support/%.S
	$(RISCV_PREFIX)gcc -march=rv64gc_zicsr_zba_zbb_zbs_zicond_zcb -mabi=lp64 -nostdlib \
		-Wl,-Ttext=0x80000000,-e,0x80000000 -o target/$*.elf $<
	$(RISCV_PREFIX)objcopy -O binary target/$*.elf $@

# The debug module and the cores' debug mode, over the simulated JTAG port.
$(LOCALS_TARGET): tests/debug/locals.c
$(DEBUG_TARGET): tests/debug/target.S
$(DEBUG_TARGET) $(LOCALS_TARGET):
	@mkdir -p $(@D)
	$(RISCV_PREFIX)gcc -march=rv64gc_zicsr_zifencei -mabi=lp64d -mcmodel=medany -g -nostdlib -static \
		-Wl,--no-warn-rwx-segments -Wl,--no-relax -Wl,-n -Wl,-Ttext=0x80000000 -o $@ $<

debug-tests: $(SOC_SIM) $(SOC_SMP_SIM) $(DEBUG_TARGET)
	tests/debug/dmi_test.py $(SOC_SIM) $(DEBUG_TARGET)
	tests/debug/dmi_test.py --harts 2 $(SOC_SMP_SIM) $(DEBUG_TARGET)

# The same with GDB, which needs OpenOCD.
gdb-tests: $(SOC_SIM) $(SOC_SMP_SIM) $(DEBUG_TARGET)
	tests/debug/gdb_test.py $(SOC_SIM) $(DEBUG_TARGET)
	tests/debug/gdb_test.py --harts 2 $(SOC_SMP_SIM) $(DEBUG_TARGET)

include mk/board.mk

# Keep the assembler's line numbers for the viewer.
riscv-tests: export RISCV_GCC ?= $(RISCV_PREFIX)gcc -g
riscv-tests:
	make -k -C riscv-tests/isa XLEN=64 RISCV_PREFIX=$(RISCV_PREFIX)

# riscv-arch-test tests are shaped by the DUT config they are generated
# against: they probe for whatever it claims to implement, and the reference
# signature they self-check against is compiled in. So they are built from
# config/riscvalhalla-rv64gc, which describes this hart, and only for the
# extensions it has. ISA=rtl uses config/riscvalhalla-rtl instead.
#
# Despite the name, EXTENSIONS selects by DIRECTORY under riscv-arch-test/tests
# -- the generator globs "*/<name>/*" -- so these are test-group names, which is
# why Sv and ExceptionsSv sit beside extension names like Zba. A group still has
# to survive the config's own filter: its tests name the extensions they need,
# and riscvalhalla-rv64gc.yaml has to claim them. The privileged groups also
# need include_priv_tests in test_config.yaml, without which they are dropped
# whole.
ARCH_TEST_CONFIG            := $(CURDIR)/config/$(ARCH_CONFIG)/test_config.yaml
# Both configurations select the same groups. The DUT descriptions filter individual tests.
ARCH_TEST_GROUPS := I M F D ZfaF ZfaD Zfhmin ZfhminD Misalign MisalignF MisalignD MisalignZca \
	Zicsr ZicsrF Zmmul Zicntr ZicntrS ZicntrU Zihpm Zifencei Zihintntl \
	ZihintntlZca Zihintpause Zic64bZicboz Zicbom Zicbop Zicboz Zalrsc Zaamo \
	ZawrsSm ZawrsS ZawrsU Zba Zbb Zbs Zca Zcb ZcbM ZcbZba ZcbZbb Zcd Zcmop Zicond \
	Zimop Za64rs Sv Svbare Svade Svinval Svnapot Svpbmt SvZicbo ExceptionsSm \
	ExceptionsS ExceptionsU ExceptionsSv ExceptionsF ExceptionsZaamo \
	ExceptionsZalrsc ExceptionsSvZaamo ExceptionsSvZalrsc ExceptionsZc \
	ExceptionsZicboSm ExceptionsZicboS ExceptionsZicboU InterruptsSm InterruptsS \
	InterruptsU InterruptsSSm InterruptsSstc Sm SmF S U UF Ssccptr SscofpmfSm \
	SscofpmfS SscofpmfU Sscounterenw Ssnpm Sstvala Sstvecd Ssu64xl Supm
comma := ,
ARCH_TEST_EXTENSIONS := $(subst $(empty) ,$(comma),$(strip $(ARCH_TEST_GROUPS)))

riscv-arch-test:
	make -k -C riscv-arch-test elfs CONFIG_FILES=$(ARCH_TEST_CONFIG) \
		EXTENSIONS=$(ARCH_TEST_EXTENSIONS)
