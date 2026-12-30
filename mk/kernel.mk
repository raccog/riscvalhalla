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
	STD_DIR=target/std-tests KERNEL_TIME_HZ=1200000 scripts/std-program.sh notes checks crates visits fetch ntp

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
