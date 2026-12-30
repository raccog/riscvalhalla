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
		-p shell -p entropy $(if $(ssh_keys),-p ssh-server) $(network_features) && \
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
	$(if $(ssh_keys),cp kernel/target/$(KERNEL_TARGET)/release/ssh-server target/ssh-server.elf)

# Sends a program of kernel/programs/src/bin/ to a board whose kernel has the SSH server, where `run`
# starts it. It takes the place of one with the same name.
#   make send PROGRAM=primes2 BOARD=192.168.1.50
send:
	$(if $(filter file,$(origin PROGRAM)),$(error PROGRAM has to name one, such as PROGRAM=primes2))
	$(if $(BOARD),,$(error BOARD has to be the board's address))
	cd kernel && cargo build --release -p programs --bin $(PROGRAM)
	ssh $(BOARD) put $(PROGRAM) < kernel/target/$(KERNEL_TARGET)/release/$(PROGRAM)

# The same for where there is no Ethernet controller, as in the simulator: what simulates one is in
# place of the driver.
KERNEL_SIMULATED = init console simulated-ethernet network shell shell entropy \
	$(if $(ssh_keys),ssh-server)
kernel-simulated: kernel
	cd kernel && KERNEL_PROGRAMS=$(call colons,$(KERNEL_SIMULATED:%=$(CURDIR)/target/%.elf)) \
		cargo build --release --target-dir target/simulated
	cp kernel/target/simulated/$(KERNEL_TARGET)/release/kernel target/kernel-simulated.elf

# The same kernel with kernel/tester beside the console server, in target/kernel-exit.elf and so
# on, one for each scenario. Its turns are shorter than on the board, 1 ms there, for the RTL's
# sake.
KERNEL_SCENARIOS := exit fault loop signals read tags heap hand build cores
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
# Most of a program's file is symbols, and the simulation takes long to load them.
$(KERNEL_ENTROPY): STRIP_PROGRAMS = $(RISCV_PREFIX)strip $$programs/tester $$programs/console $$programs/entropy &&
.PHONY: $(KERNEL_TESTERS) $(KERNEL_NET_TESTERS) $(KERNEL_ENTROPY)
$(KERNEL_TESTERS) $(KERNEL_NET_TESTERS) $(KERNEL_ENTROPY): target/kernel-%.elf:
	cd kernel && SCENARIO=$* KERNEL_TIME_HZ=$(KERNEL_TESTERS_HZ) \
		cargo build --release --target-dir target/$* -p tester -p console -p ethernet -p network \
		-p entropy --features network/echo
	cd kernel && programs=$(CURDIR)/kernel/target/$*/$(KERNEL_TARGET)/release && $(STRIP_PROGRAMS) \
		KERNEL_PROGRAMS=$(call colons,$(patsubst %,$$programs/%,tester console $(KERNEL_OTHERS))) \
		KERNEL_TIME_HZ=$(KERNEL_TESTERS_HZ) cargo build --release --target-dir target/$*
	@mkdir -p target
	cp kernel/target/$*/$(KERNEL_TARGET)/release/kernel $@

# The kernel as it is used, but with the tests' password. The first has time that goes ten times as
# fast. The second is to log in over the network. The third sends back test frames, and has no
# password. The fourth has the SSH server, for a key that is made for the tests, and without the
# programs' symbols, as the simulation takes long to load them.
KERNEL_SSH := target/kernel-ssh.elf
KERNEL_LOGINS := target/kernel-login.elf target/kernel-net-login.elf target/kernel-echo.elf $(KERNEL_SSH)
target/kernel-net-login.elf target/kernel-echo.elf: KERNEL_TESTERS_HZ := 12000000
# A second of the kernel's is so short that the tests can wait for the 30 that a visitor has.
$(KERNEL_SSH): KERNEL_TESTERS_HZ := 1200000
SSH_TEST_KEY := target/ssh-test/id_ed25519
$(KERNEL_SSH): LOGIN_KEYS := $(CURDIR)/$(SSH_TEST_KEY).pub
$(KERNEL_SSH): $(SSH_TEST_KEY).pub
$(KERNEL_SSH): STRIP_LOGIN = $(RISCV_PREFIX)strip $$programs/init $$programs/console \
	$$programs/ethernet $$programs/network $$programs/shell $$programs/entropy &&
$(SSH_TEST_KEY).pub:
	@mkdir -p $(@D)
	rm -f $(SSH_TEST_KEY)
	ssh-keygen -q -t ed25519 -N '' -C test -f $(SSH_TEST_KEY)
target/kernel-echo.elf: LOGIN_FEATURES := --features network/echo
target/kernel-echo.elf: TEST_PASSWORD :=
.PHONY: $(KERNEL_LOGINS)
$(KERNEL_LOGINS): target/kernel-%.elf:
	cd kernel && export PASSWORD_FILE='$(TEST_PASSWORD)' SSH_KEYS='$(LOGIN_KEYS)' \
		KERNEL_TIME_HZ=$(KERNEL_TESTERS_HZ) && \
		cargo build --release --target-dir target/$* -p programs && \
		programs=$(CURDIR)/kernel/target/$*/$(KERNEL_TARGET)/release && \
		SHELL_PROGRAMS=$$programs/hello:$$programs/primes:$$programs/trial \
		cargo build --release --target-dir target/$* -p init -p console -p ethernet -p network \
		-p shell -p entropy $(if $(LOGIN_KEYS),-p ssh-server) $(LOGIN_FEATURES) && \
		$(STRIP_LOGIN) \
		KERNEL_PROGRAMS=$(call colons,$(patsubst %,$$programs/%,init console ethernet network shell shell \
			entropy $(if $(LOGIN_KEYS),ssh-server))) \
		cargo build --release --target-dir target/$*
	@mkdir -p target
	cp kernel/target/$*/$(KERNEL_TARGET)/release/kernel $@

# The microkernel in the viewer. HARTS and VIEWER_ARGS are as for `viewer`.
viewer-kernel: kernel-simulated
	cd viewer && cargo run --release -- --harts $(HARTS) $(VIEWER_ARGS) $(CURDIR)/target/kernel-simulated.elf

# The capabilities and messages on this machine, and then the kernel on two harts of the simulator,
# and on two cores in lockstep with it.
kernel-tests kernel-net-tests: override PASSWORD_FILE :=
kernel-tests kernel-net-tests: override SSH_KEYS :=
kernel-tests kernel-net-tests: override STACK := ip
kernel-tests: fs-tests kernel-simulated kernel-testers target/kernel-login.elf
	cd kernel && cargo test -p capability -p frames -p heap -p ip -p loader -p password -p random -p simulated-network -p ssh \
		--target $$(rustc --print host-tuple)
	cargo test --release --features rtl --test kernel

# The IP stack on this machine, with a network that is not real.
ip-tests:
	cd kernel && cargo test -p ip --target $$(rustc --print host-tuple)

# The block devices, filesystem and image tool run on the host, without the simulator.
HOST_TARGET = $(shell rustc --print host-tuple)
fs-tests:
	cd kernel && cargo test -p block -p fs --features fs/host --target $(HOST_TARGET)

fs-image:
	cd kernel && cargo build --release -p fs --bin fs-image --features host --target $(HOST_TARGET)
	@mkdir -p target
	cp kernel/target/$(HOST_TARGET)/release/fs-image target/fs-image
