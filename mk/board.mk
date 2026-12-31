# The same on the Nexys A7-100T. `make fpga` needs Vivado, and so does programming.
# HARTS=1 is for one core, which is built, programmed and tested apart from two.
FPGA_DIR := target/fpga$(if $(filter-out 1,$(HARTS)),-$(HARTS))
FPGA_BIT ?= $(FPGA_DIR)/nexys_a7.bit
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
FPGA_INPUTS := $(FPGA_DIR)/inputs.sha256
FPGA_DEPS   := $(FPGA_SRC) $(FPGA_ROM) $(FPGA_SECRET) rtl/fpga/nexys_a7.xdc rtl/fpga/build.tcl
.PHONY: fpga-secret fpga-inputs
fpga-secret fpga-inputs:
$(FPGA_SECRET): $(if $(SECRET_FILE),fpga-secret)
	@mkdir -p $(FPGA_DIR)
	@rtl/fpga/secrethex.py $@ $(SECRET_FILE)

# Hash all inputs so git checkouts or timestamp changes do not trigger a 10-minute Vivado rebuild
# when the RTL, boot ROM, secret, constraints and build script are byte-for-byte unchanged.
$(FPGA_INPUTS): $(FPGA_DEPS) fpga-inputs
	@mkdir -p $(FPGA_DIR)
	@python3 rtl/fpga/inputs.py $@ $(HARTS) $(FPGA_DEPS)

$(FPGA_DIR)/nexys_a7.bit: $(FPGA_INPUTS)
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
