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

.PHONY: all tests send std-program card-tests card-image bench bench-cpu bench-elfs profile profile-cpu clean lint sim linux opensbi linux-kernel linux-initramfs linux-images linux-rtl run run-kernel sail saildiff lockstep lockstep-tests lockstep-bins riscv-tests riscv-arch-test rtl-lint rtl-tests rtl viewer viewer-linux viewer-tests viewer-kernel kernel kernel-simulated kernel-testers kernel-tests kernel-proofs kernel-verus kernel-net-tests kernel-entropy-tests kernel-ssh-tests ip-tests fs-tests fs-image rtl-tests-spike rtl-fpu-test rtl-ethernet-test soc-sim soc-cycles soc-tests soc-sd-tests soc-smp-tests soc-net-tests debug-tests gdb-tests fpga fpga-program fpga-run fpga-reset fpga-tests netboot netboot-linux board-images board-linux board-console sd-image soc-linux board-bench board-speed soc-bench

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

# The microkernel, into target/kernel.elf, with its programs, init.elf, console.elf,
# ethernet.elf, simulated-ethernet.elf, network.elf, shell.elf and entropy.elf. It needs
# `rustup target add riscv64imac-unknown-none-elf` once.
#
# The shell asks for the password in PASSWORD_FILE, which has to be outside of the repository, and
# only its hash gets into the image. The tests have a password of their own, and a kernel without.
PASSWORD_FILE ?=
# STACK=echo has the network server send back test frames, for tools/board-frames, in place of the
# IP stack in kernel/ip.
STACK ?= ip
network_features = $(if $(filter-out ip echo,$(STACK)),$(error STACK has to be ip or echo),$(if \
	$(filter echo,$(STACK)),--features network/echo))
TEST_PASSWORD := $(CURDIR)/tests/support/shell-password.txt
password = $(if $(filter $(CURDIR)/%,$(abspath $(PASSWORD_FILE))),$(error PASSWORD_FILE has to be \
	outside of the repository, so that it is never committed),$(abspath $(PASSWORD_FILE)))
# SSH_KEYS names files with the public keys of who may log in by SSH, such as ~/.ssh/id_ed25519.pub.
# With them the kernel has the SSH server, on port 22, and nothing listens on port 23.
ssh_keys = $(abspath $(patsubst ~/%,$(HOME)/%,$(SSH_KEYS)))
# A list as KERNEL_PROGRAMS has it.
empty :=
colons = $(subst $(empty) ,:,$(strip $(1)))
KERNEL_TARGET := riscv64imac-unknown-none-elf
kernel:
	cd kernel && export PASSWORD_FILE='$(password)' SSH_KEYS='$(ssh_keys)' && \
		cargo build --release -p programs && \
		cargo build --release -p init -p console -p ethernet -p simulated-ethernet -p network \
		-p shell -p entropy -p card -p files $(if $(ssh_keys),-p ssh-server) $(network_features) && \
		cargo build --release
	@mkdir -p target
	cp kernel/target/$(KERNEL_TARGET)/release/kernel target/kernel.elf
	cp kernel/target/$(KERNEL_TARGET)/release/init target/init.elf
	cp kernel/target/$(KERNEL_TARGET)/release/console target/console.elf
	cp kernel/target/$(KERNEL_TARGET)/release/ethernet target/ethernet.elf
	cp kernel/target/$(KERNEL_TARGET)/release/simulated-ethernet target/simulated-ethernet.elf
	cp kernel/target/$(KERNEL_TARGET)/release/network target/network.elf
	cp kernel/target/$(KERNEL_TARGET)/release/shell target/shell.elf
	cp kernel/target/$(KERNEL_TARGET)/release/entropy target/entropy.elf
	cp kernel/target/$(KERNEL_TARGET)/release/card target/card.elf
	cp kernel/target/$(KERNEL_TARGET)/release/files target/files.elf
	$(if $(ssh_keys),cp kernel/target/$(KERNEL_TARGET)/release/ssh-server target/ssh-server.elf)

# Builds a program with Rust's standard library, kernel/std/programs/src/bin/$(PROGRAM).rs, into
# target/std/bin/. It takes several at once too.
#   make std-program PROGRAM=notes
std-program:
	$(if $(filter file undefined,$(origin PROGRAM)),$(error PROGRAM has to name one, such as PROGRAM=notes))
	scripts/std-program.sh $(PROGRAM)

# Those that the tests run, with the time of the kernel for these.
.PHONY: std-tests
std-tests:
	STD_DIR=target/std-tests KERNEL_TIME_HZ=1200000 scripts/std-program.sh notes checks crates visits

# Sends a program of kernel/programs/src/bin/, or of kernel/std/programs/src/bin/, to a board whose
# kernel has the SSH server, where `run` starts it. It takes the place of one with the same name.
#   make send PROGRAM=primes2 BOARD=192.168.1.50
send:
	$(if $(filter file,$(origin PROGRAM)),$(error PROGRAM has to name one, such as PROGRAM=primes2))
	$(if $(BOARD),,$(error BOARD has to be the board's address))
	$(if $(is_std),scripts/std-program.sh $(PROGRAM),cd kernel && cargo build --release -p programs \
		--bin $(PROGRAM))
	ssh $(BOARD) put $(PROGRAM) < $(if \
		$(is_std),target/std/bin/$(PROGRAM),kernel/target/$(KERNEL_TARGET)/release/$(PROGRAM))
is_std = $(wildcard kernel/std/programs/src/bin/$(PROGRAM).rs)

# The same for where there is no Ethernet controller, as in the simulator: what simulates one is in
# place of the driver.
KERNEL_SIMULATED = init console simulated-ethernet network shell shell entropy \
	$(if $(ssh_keys),ssh-server,none) card files
kernel-simulated: kernel
	cd kernel && KERNEL_PROGRAMS=$(call colons,$(subst /none.elf,/none,$(KERNEL_SIMULATED:%=$(CURDIR)/target/%.elf))) \
		cargo build --release --target-dir target/simulated
	cp kernel/target/simulated/$(KERNEL_TARGET)/release/kernel target/kernel-simulated.elf

# The same kernel with kernel/tester beside the console server, in target/kernel-exit.elf and so
# on, one for each scenario. Its turns are shorter than on the board, 1 ms there, for the RTL's
# sake.
KERNEL_SCENARIOS := exit fault loop signals read tags heap mapping high hand build cores
KERNEL_TESTERS_HZ ?= 1200000
KERNEL_TESTERS := $(KERNEL_SCENARIOS:%=target/kernel-%.elf)
kernel-testers: $(KERNEL_TESTERS)
# These have the Ethernet driver and the network server in place of the second tester, and turns as on
# the board, where they are to run.
KERNEL_NET_TESTERS := target/kernel-network.elf target/kernel-loopback.elf
$(KERNEL_NET_TESTERS): KERNEL_TESTERS_HZ := 12000000
$(KERNEL_NET_TESTERS): KERNEL_OTHERS := ethernet network
KERNEL_OTHERS := tester
# This has the entropy server there.
KERNEL_ENTROPY := target/kernel-entropy.elf
$(KERNEL_ENTROPY): KERNEL_TESTERS_HZ := 12000000
$(KERNEL_ENTROPY): KERNEL_OTHERS := entropy
.PHONY: $(KERNEL_TESTERS) $(KERNEL_NET_TESTERS) $(KERNEL_ENTROPY)
$(KERNEL_TESTERS) $(KERNEL_NET_TESTERS) $(KERNEL_ENTROPY): target/kernel-%.elf:
	cd kernel && SCENARIO=$* KERNEL_TIME_HZ=$(KERNEL_TESTERS_HZ) \
		cargo build --release --target-dir target/$* -p tester -p console -p ethernet -p network \
		-p entropy --features network/echo
	cd kernel && programs=$(CURDIR)/kernel/target/$*/$(KERNEL_TARGET)/release && \
		KERNEL_PROGRAMS=$(call colons,$(patsubst %,$$programs/%,tester console $(KERNEL_OTHERS))) \
		KERNEL_TIME_HZ=$(KERNEL_TESTERS_HZ) cargo build --release --target-dir target/$*
	@mkdir -p target
	cp kernel/target/$*/$(KERNEL_TARGET)/release/kernel $@

# The kernel as it is used, but with the tests' password. The first has time that goes ten times as
# fast. The second is to log in over the network. The third sends back test frames, and has no
# password. The fourth has the SSH server, for a key that is made for the tests. The last has a network
# that is simulated, with visitors for port 80.
KERNEL_SSH := target/kernel-ssh.elf
KERNEL_LOGINS := target/kernel-login.elf target/kernel-net-login.elf target/kernel-echo.elf $(KERNEL_SSH) \
	target/kernel-visitors.elf
target/kernel-net-login.elf target/kernel-echo.elf: KERNEL_TESTERS_HZ := 12000000
# A second of the kernel's is so short that the tests can wait for the 30 that a visitor has.
$(KERNEL_SSH): KERNEL_TESTERS_HZ := 1200000
SSH_TEST_KEY := target/ssh-test/id_ed25519
$(KERNEL_SSH): LOGIN_KEYS := $(CURDIR)/$(SSH_TEST_KEY).pub
$(KERNEL_SSH): $(SSH_TEST_KEY).pub
$(SSH_TEST_KEY).pub:
	@mkdir -p $(@D)
	rm -f $(SSH_TEST_KEY)
	ssh-keygen -q -t ed25519 -N '' -C test -f $(SSH_TEST_KEY)
target/kernel-echo.elf: LOGIN_FEATURES := --features network/echo
target/kernel-echo.elf: TEST_PASSWORD :=
LOGIN_ETHERNET := ethernet
target/kernel-visitors.elf: LOGIN_ETHERNET := simulated-ethernet
target/kernel-visitors.elf: LOGIN_FEATURES := --features simulated-ethernet/visitors
.PHONY: $(KERNEL_LOGINS)
$(KERNEL_LOGINS): target/kernel-%.elf:
	cd kernel && export PASSWORD_FILE='$(TEST_PASSWORD)' SSH_KEYS='$(LOGIN_KEYS)' \
		KERNEL_TIME_HZ=$(KERNEL_TESTERS_HZ) && \
		cargo build --release --target-dir target/$* -p programs && \
		programs=$(CURDIR)/kernel/target/$*/$(KERNEL_TARGET)/release && \
		SHELL_PROGRAMS=$$programs/hello:$$programs/primes:$$programs/trial \
		cargo build --release --target-dir target/$* -p init -p console -p $(LOGIN_ETHERNET) -p network \
		-p shell -p entropy -p card -p files $(if $(LOGIN_KEYS),-p ssh-server) $(LOGIN_FEATURES) && \
		KERNEL_PROGRAMS=$(call colons,$(patsubst %,$$programs/%,init console $(LOGIN_ETHERNET) network shell shell \
			entropy $(if $(LOGIN_KEYS),ssh-server,none) card files)) \
		cargo build --release --target-dir target/$*
	@mkdir -p target
	cp kernel/target/$*/$(KERNEL_TARGET)/release/kernel $@

# An SD card for the microkernel's files, as the file CARD, for `make run-kernel CARD=...` or to be written
# to a card. With BOOT=target/kernel.elf the board starts that kernel from it, and else over the network.
card-image: CARD ?= target/card.img
card-image: BOOT ?=
card-image: fs-image
	$(if $(wildcard $(CARD)),$(error $(CARD) is there already, and may have files that are nowhere else))
	@mkdir -p $(dir $(CARD))
	rm -f $(CARD).volume
	target/fs-image create $(CARD).volume 256
	$(if $(BOOT),$(RISCV_PREFIX)objcopy -O binary $(BOOT) $(CARD).kernel)
	tools/sdimage.py --volume $(CARD).volume $(CARD) $(if $(BOOT),$(CARD).kernel@0x80000000)
	rm -f $(CARD).volume $(CARD).kernel

# The microkernel in the viewer. HARTS and VIEWER_ARGS are as for `viewer`.
viewer-kernel: kernel-simulated
	cd viewer && cargo run --release -- --harts $(HARTS) $(VIEWER_ARGS) $(CURDIR)/target/kernel-simulated.elf

# The capabilities and messages on this machine, and then the kernel on two harts of the simulator,
# and on two cores in lockstep with it.
kernel-tests kernel-net-tests: override PASSWORD_FILE :=
kernel-tests kernel-net-tests: override SSH_KEYS :=
kernel-tests kernel-net-tests: override STACK := ip
kernel-tests: fs-tests fs-image kernel-simulated kernel-testers target/kernel-login.elf \
		target/kernel-visitors.elf std-tests
	cd kernel && cargo test -p capability -p frames -p heap -p ip -p loader -p password -p random -p simulated-network -p ssh \
		--target $$(rustc --print host-tuple)
	cargo test --release --features rtl --test kernel

# Proofs of the capability code, with Kani: `cargo install --locked kani-verifier && cargo kani setup`.
# Each may take 9 GB, so only a few run at a time.
PROOFS_AT_ONCE ?= 4
kernel-proofs:
	cd kernel && cargo kani -Z stubbing -p capability --target-dir target/kani \
		-j $(PROOFS_AT_ONCE) --output-format terse

# Proofs of the capability code for any number of slots, with Verus. VERUS is the directory of a release of
# https://github.com/verus-lang/verus of the same date as the kernel's `vstd`.
kernel-verus: export CARGO_BUILD_TARGET := $(shell rustc --print host-tuple)
kernel-verus: export PATH := $(VERUS):$(PATH)
kernel-verus:
	cd kernel && cargo verus focus -p capability --target-dir target/verus -- --triggers-mode silent

# The IP stack on this machine, with a network that is not real.
ip-tests:
	cd kernel && cargo test -p ip --target $$(rustc --print host-tuple)

# The block devices, filesystem and image tool run on the host, without the simulator.
HOST_TARGET = $(shell rustc --print host-tuple)
fs-tests:
	cd kernel && cargo test -p block -p fs -p sd -p storage --features fs/host --target $(HOST_TARGET)

fs-image:
	cd kernel && cargo build --release -p fs --bin fs-image --features host --target $(HOST_TARGET)
	@mkdir -p target
	cp kernel/target/$(HOST_TARGET)/release/fs-image target/fs-image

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

# The SSH server, there too, with the clients of OpenSSH and QEMU's network.
kernel-ssh-tests: $(SOC_SMP_SIM) $(KERNEL_SSH) fs-image std-tests
	$(RISCV_PREFIX)objcopy -O binary $(KERNEL_SSH) target/kernel-ssh.bin
	tools/sdimage.py --mib 64 target/kernel-ssh.img target/kernel-ssh.bin@0x80000000
	tests/soc/ssh_test.py $(SSH_TEST_ARGS) $(SOC_SMP_SIM) target/kernel-ssh.img $(SSH_TEST_KEY)

# The probe against the core, the viewer's window without a screen, and its disassembler
# against binutils. The debug target has line numbers for the source view.
DEBUG_TARGET := target/debug-target.elf
viewer-tests: riscv-tests $(DEBUG_TARGET)
	cargo test --release --features probe --test probe
	cd viewer && VIEWER_DEBUG_ELF=$(CURDIR)/$(DEBUG_TARGET) OBJDUMP=$(RISCV_PREFIX)objdump \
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
	mv $@.new $@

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
$(DEBUG_TARGET): tests/debug/target.S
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

# The same on the Nexys A7-100T. `make fpga` needs Vivado, and so does programming.
# HARTS=1 is for one core, which is built, programmed and tested apart from two.
FPGA_DIR := target/fpga$(if $(filter-out 1,$(HARTS)),-$(HARTS))
FPGA_BIT := $(FPGA_DIR)/nexys_a7.bit
PORT     ?= /dev/ttyUSB1

FPGA_SRC := $(SOC_SRC) rtl/fpga/rings.sv rtl/fpga/nexys_a7.sv $(wildcard rtl/fpga/litedram/*.v)
FPGA_ROM := $(SOC_DIR)/bootrom.hex $(wildcard rtl/fpga/litedram/*.init)

# The board's secret, from which its SSH server makes the host key: 32 random bytes in a file outside
# the repository. It needs to be given only once, as it stays in target/ then:
#
#   (umask 077 && head -c 32 /dev/urandom > ~/.riscvalhalla-board-secret)
#   make fpga SECRET_FILE=~/.riscvalhalla-board-secret
SECRET_FILE ?=
FPGA_SECRET := $(FPGA_DIR)/secret.hex
.PHONY: fpga-secret
fpga-secret:
$(FPGA_SECRET): fpga-secret
	@mkdir -p $(FPGA_DIR)
	@rtl/fpga/secrethex.py $@ $(SECRET_FILE)

$(FPGA_BIT): $(FPGA_SRC) $(FPGA_ROM) $(FPGA_SECRET) rtl/fpga/nexys_a7.xdc rtl/fpga/build.tcl
	@mkdir -p $(FPGA_DIR) && chmod 700 $(FPGA_DIR)  # the files that Vivado overwrites keep their mode
	cp $(FPGA_ROM) $(FPGA_DIR)/
	umask 077 && cd $(FPGA_DIR) && vivado -mode batch -nojournal -log build.log -source $(CURDIR)/rtl/fpga/build.tcl \
		-tclargs $(HARTS) $(abspath $(FPGA_SRC))

fpga: $(FPGA_BIT)

fpga-program: $(FPGA_BIT)
	vivado -mode batch -nojournal -nolog -source rtl/fpga/program.tcl -tclargs $(abspath $(FPGA_BIT))

# Runs a program on the board, by default the one that says hello:
#
#   make fpga-run PROGRAM=target/soc/devices.elf
PROGRAM ?= $(SOC_DIR)/hello.elf
fpga-run: $(PROGRAM)
	tools/board.py --port $(PORT) run $(PROGRAM)

# What CPU_RESET does, over the USB cable; needs OpenOCD.
fpga-reset:
	openocd -c "set HARTS $(HARTS)" -f tools/openocd/nexys_a7.cfg -c "init; reset run; shutdown"

# Serves a program to boards that boot over the network, until Ctrl-C:
#
#   make netboot ELF=kernel.elf
netboot:
	@test -n "$(ELF)" || { echo "usage: make netboot ELF=<elf>"; exit 2; }
	tools/netboot.py $(ELF)

# The same for the images of `make board-linux`.
netboot-linux: board-images
	tools/netboot.py $(BOARD_FILES)

# Boots the RTL core's images on the board, and stays on as its console. Reset the
# board first, with `make fpga-program` or CPU_RESET, if Linux is running on it.
#
#   make board-linux BOARD_ARGS='--times --input cpi'
#
# HARTS=1 boots a kernel for one core, for a board programmed with
# `make fpga-program HARTS=1`.
#
# To the images it adds a device tree, a shim that turns the counters on, `cpi`, which
# reads them, and an SSH server that lets in whoever has a key of SSH_KEYS, by default this
# user's own.
DTC          ?= dtc
BOARD_SRC    := config/linux/board
BOARD_IMAGES := target/linux/rtl
BOARD_DIR    := $(BOARD_IMAGES)/board
BOARD_INITRD := 0x87a00000
BOARD_DTB    := 0x87e00000

$(BOARD_DIR)/shim.bin: $(BOARD_SRC)/shim.S
	@mkdir -p $(@D)
	$(RISCV_PREFIX)gcc -march=rv64i_zicsr -mabi=lp64 -nostdlib -nostartfiles \
		-Wl,-Ttext=0x80200000 -o $(@D)/shim.elf $<
	$(RISCV_PREFIX)objcopy -O binary $(@D)/shim.elf $@

# The kernel unpacks archives that follow one another.
# After a change of SSH_KEYS, remove it.
SSH_KEYS ?=
$(BOARD_DIR)/initramfs.cpio.gz: $(BOARD_SRC)/cpi.c $(BOARD_IMAGES)/initramfs.cpio.gz scripts/build-linux.sh
	@ISA=rtl scripts/build-linux.sh board-cpi
	@ISA=rtl SSH_KEYS="$(SSH_KEYS)" scripts/build-linux.sh board-ssh
	cat $(BOARD_IMAGES)/initramfs.cpio.gz $(@D)/cpi.cpio.gz $(@D)/ssh.cpio.gz > $@

$(BOARD_DIR)/nexys-a7-$(HARTS).dtb: $(BOARD_SRC)/nexys-a7.dts $(BOARD_DIR)/initramfs.cpio.gz
	$(RISCV_PREFIX)cpp -nostdinc -undef -x assembler-with-cpp -P -DHARTS=$(HARTS) -DINITRD_START=$(BOARD_INITRD) \
		-DINITRD_END="($(BOARD_INITRD) + $$(wc -c < $(BOARD_DIR)/initramfs.cpio.gz))" $< \
		| $(DTC) -q -I dts -O dtb -o $@ -

# What goes where: first what is started, and last what that gets in a1.
BOARD_FILES = $(BOARD_DIR)/shim.bin@0x80200000 $(BOARD_IMAGES)/fw_jump.bin@0x80000000 \
	$(BOARD_IMAGES)/Image$(if $(LINUX_SMP),-smp)@0x80400000 $(BOARD_DIR)/initramfs.cpio.gz@$(BOARD_INITRD) \
	$(BOARD_DIR)/nexys-a7-$(HARTS).dtb@$(BOARD_DTB)

board-images:
	@$(MAKE) linux-images ISA=rtl SMP=$(LINUX_SMP)
	@$(MAKE) $(BOARD_DIR)/shim.bin $(BOARD_DIR)/nexys-a7-$(HARTS).dtb

board-linux: board-images
	tools/board.py --port $(PORT) --timeout 300 $(BOARD_ARGS) boot $(BOARD_FILES)

# The same for an SD card, from which the board boots by itself. Write the image to the
# whole card. `make board-console` is the terminal for it.
SD_IMAGE := $(BOARD_DIR)/sdcard-$(HARTS).img
sd-image: board-images
	tools/sdimage.py $(SD_IMAGE) $(BOARD_FILES)

board-console:
	tools/board.py --port $(PORT) --timeout 300 $(BOARD_ARGS) console

# Boots Linux from such a card in the simulation of the whole design. NET=1 connects it to
# the network of tools/simnet.py, with options from NET_ARGS; that needs QEMU.
NET      ?=
NET_ARGS ?=
SD_CARD := $(BOARD_DIR)/sdcard-$(HARTS)-sim.img
soc-linux: $(if $(LINUX_SMP),$(SOC_SMP_SIM),$(SOC_SIM)) board-images
	tools/sdimage.py --mib 1100 $(SD_CARD) $(BOARD_FILES)
	$(if $(NET),tools/simnet.py $(NET_ARGS)) tools/board.py --sim "$< --sd $(SD_CARD)$(if $(NET), --net {net})" \
		--timeout $(if $(NET),7200,1800) $(BOARD_ARGS) console

FPGA_PROGRAMS := $(if $(filter-out 1,$(HARTS)),$(SOC_SMP_PROGRAMS)) $(SOC_PROGRAMS)
# The simulation leaves out Svnapot's test, whose 2 MiB take it over 15 minutes to load.
fpga-tests: $(FPGA_PROGRAMS) $(SOC_DIR)/memory.elf
	tools/board.py --port $(PORT) --timeout 300 test $(FPGA_PROGRAMS) $(SOC_DIR)/memory.elf \
		$(SOC_TESTS) $(call soc_tests,rv64ssvnapot-p) $(SOC_VM_TESTS)

# CoreMark and Dhrystone on the board, or, much shorter, in the simulation of the whole
# design; bench/ has them. -march is all that differs from how the design before this
# one, on branch aigen, was measured, and neither program uses what it had besides.
RTL_BENCH_DIR    := target/bench/rtl
RTL_BENCH_ARCH   := rv64imac_zicsr_zifencei
RTL_BENCH_CC     := $(RISCV_PREFIX)gcc -march=$(RTL_BENCH_ARCH) -mabi=lp64 -mcmodel=medany -static \
	-O2 -ffast-math -fno-common -fno-builtin-printf -fno-tree-loop-distribute-patterns \
	-nostdlib -nostartfiles -isystem bench/rt/include -Wl,--no-warn-rwx-segments -T tests/soc/link.ld
RTL_BENCH_RT     := bench/rt/crt.S bench/rt/rt.c
RTL_BENCH_DEPS   := $(RTL_BENCH_RT) $(wildcard bench/rt/include/*.h) tests/soc/link.ld
COREMARK_SRC     := $(wildcard bench/coremark/*.c)
DHRYSTONE_SRC    := $(wildcard bench/dhrystone/*.c) bench/rt/dhry_glue.c
RTL_BENCH_BOARD  := $(RTL_BENCH_DIR)/coremark-1500.elf $(RTL_BENCH_DIR)/dhrystone-2000000.elf
RTL_BENCH_SIM    := $(RTL_BENCH_DIR)/coremark-10.elf $(RTL_BENCH_DIR)/dhrystone-2000.elf

# The number in a name is how many passes it makes.
$(RTL_BENCH_DIR)/coremark-%.elf: $(COREMARK_SRC) $(wildcard bench/coremark/*.h) $(RTL_BENCH_DEPS)
	@mkdir -p $(@D)
	$(RTL_BENCH_CC) -Ibench/coremark -DITERATIONS=$* -DPERFORMANCE_RUN=1 \
		'-DCOMPILER_FLAGS="-O2 -march=$(RTL_BENCH_ARCH)"' $(COREMARK_SRC) $(RTL_BENCH_RT) -o $@

$(RTL_BENCH_DIR)/dhrystone-%.elf: $(DHRYSTONE_SRC) $(wildcard bench/dhrystone/*.h) $(RTL_BENCH_DEPS)
	@mkdir -p $(@D)
	$(RTL_BENCH_CC) -std=gnu99 -Ibench/dhrystone -DNUMBER_OF_RUNS=$* \
		-Ddebug_printf=bench_dprintf -Dprintf=bench_printf \
		-Wno-implicit-int -Wno-implicit-function-declaration -Wno-return-type \
		$(DHRYSTONE_SRC) $(RTL_BENCH_RT) -o $@

board-bench: $(RTL_BENCH_BOARD)
	tools/bench.py --port $(PORT) $(RTL_BENCH_BOARD)

# How fast the memory is, by the size of what is read, and if the design
# has two cores, also while the other one copies.
board-speed: $(SOC_DIR)/speed.elf
	tools/board.py --port $(PORT) --timeout 120 run $<

soc-bench: $(SOC_SIM) $(RTL_BENCH_SIM)
	tools/bench.py --sim $(SOC_SIM) $(RTL_BENCH_SIM)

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
ifeq ($(ISA),rtl)
ARCH_TEST_EXTENSIONS        := I,M,F,D,Zca,Zcd,Zaamo,Zalrsc,Za64rs,Zmmul,Zicsr,ZicsrF,Zicntr,ZicntrS,ZicntrU,Zifencei,Misalign,MisalignF,MisalignD,MisalignZca,Sv,Svbare,Svade,ExceptionsSm,ExceptionsS,ExceptionsU,ExceptionsSv,ExceptionsF,ExceptionsZaamo,ExceptionsZalrsc,ExceptionsSvZaamo,ExceptionsSvZalrsc,ExceptionsZc,InterruptsSm,InterruptsS,InterruptsU,InterruptsSSm,Sm,SmF,S,U,UF,Ssccptr,Sstvala,Sstvecd,Ssu64xl,Zba,Zbb,Zbs,Zcb,ZcbM,ZcbZba,ZcbZbb,Zcmop,Zicond,Zimop,ZawrsSm,ZawrsS,ZawrsU,ZfaF,ZfaD,Zfhmin,ZfhminD,Zihpm,Zihintntl,ZihintntlZca,Zihintpause,Zic64bZicboz,Zicbom,Zicbop,Zicboz,SvZicbo,ExceptionsZicboSm,ExceptionsZicboS,ExceptionsZicboU,InterruptsSstc,Svinval,Svnapot,Svpbmt,Sscounterenw,Ssnpm,Supm,SscofpmfSm,SscofpmfS,SscofpmfU
else
ARCH_TEST_EXTENSIONS        := I,M,F,D,ZfaF,ZfaD,Zfhmin,ZfhminD,Misalign,MisalignF,MisalignD,MisalignZca,Zicsr,ZicsrF,Zmmul,Zicntr,ZicntrS,ZicntrU,Zihpm,Zifencei,Zihintntl,ZihintntlZca,Zihintpause,Zic64bZicboz,Zicbom,Zicbop,Zicboz,Zalrsc,Zaamo,ZawrsSm,ZawrsS,ZawrsU,Zba,Zbb,Zbs,Zca,Zcb,ZcbM,ZcbZba,ZcbZbb,Zcd,Zcmop,Zicond,Zimop,Za64rs,Sv,Svbare,Svade,Svinval,Svnapot,Svpbmt,SvZicbo,ExceptionsSm,ExceptionsS,ExceptionsU,ExceptionsSv,ExceptionsF,ExceptionsZaamo,ExceptionsZalrsc,ExceptionsSvZaamo,ExceptionsSvZalrsc,ExceptionsZc,ExceptionsZicboSm,ExceptionsZicboS,ExceptionsZicboU,InterruptsSm,InterruptsS,InterruptsU,InterruptsSSm,InterruptsSstc,Sm,SmF,S,U,UF,Ssccptr,SscofpmfSm,SscofpmfS,SscofpmfU,Sscounterenw,Ssnpm,Sstvala,Sstvecd,Ssu64xl,Supm
endif

riscv-arch-test:
	make -k -C riscv-arch-test elfs CONFIG_FILES=$(ARCH_TEST_CONFIG) \
		EXTENSIONS=$(ARCH_TEST_EXTENSIONS)
