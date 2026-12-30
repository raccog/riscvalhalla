use super::*;

impl Scene<'_> {
    pub(super) fn why(&self, interrupt: bool, cause: u8) -> String {
        match (interrupt, cause) {
            (true, _) => self.interrupt(cause),
            (_, 1) => self.access_fault(Access::Fetch),
            (_, 5) => self.access_fault(Access::Load),
            (_, 7) => self.access_fault(Access::Store),
            (_, 12) => self.page_fault(Access::Fetch),
            (_, 13) => self.page_fault(Access::Load),
            (_, 15) => self.page_fault(Access::Store),
            (_, 2) => self.illegal(),
            (_, 3) => "The program has an EBREAK here.".into(),
            (_, 4 | 6) => {
                let size = 1 << (self.insn >> 12 & 3);
                let value = self.value;
                format!(
                    "Atomic accesses need a multiple of {size} for their address, not {value:x}."
                )
            }
            (_, 8) => self.system_call(),
            (_, 9) => self.firmware_call(),
            (_, 11) => "Machine mode calls itself.".into(),
            _ => String::new(),
        }
    }

    fn mode(&self) -> String {
        mode(self.registers.privilege).to_lowercase()
    }

    // ------------------------------------------------------------- memory

    /// None if addresses are physical.
    fn walk(&self, access: Access, va: u64) -> Option<Walk> {
        // Machine mode may borrow another's page table for its loads and stores.
        let space = match access {
            Access::Fetch if self.registers.privilege == MACHINE => return None,
            Access::Fetch => Space::Paged,
            _ => Space::Core,
        };
        let table = Table::of(self.registers, space).ok()?;
        Some(table.walk(va, |addr| self.read(addr)))
    }

    fn read(&self, pa: u64) -> Option<u64> {
        let mut bytes = [0; 8];
        self.bus.dma_read_bytes(pa, &mut bytes).ok()?;
        Some(u64::from_le_bytes(bytes))
    }

    fn page_fault(&self, access: Access) -> String {
        const NEAR_NULL: u64 = 0x1000;
        let va = self.value;
        // CBO.CLEAN and the like need only what a load does, but have the faults of a store.
        let is_cbo = self.insn & 0x7f == OPCODE_MISC_MEM;
        let access = match access {
            Access::Store if is_cbo && self.insn >> 20 != 4 => Access::Load,
            _ => access,
        };
        let mut why = match self.walk(access, va).map(|walk| walk.end) {
            Some(Err(wrong)) => format!("{va:x} is not mapped: {wrong}."),
            Some(Ok(page)) => match page.entry.refuses(access, self.registers) {
                Some(refusal) => format!("{va:x} is mapped to {:x}, but {refusal}.", page.pa),
                None => format!(
                    "The page table does map {va:x} by now, to {:x}. The entry has changed since the \
                     core looked: another core did that, or this one without an SFENCE.VMA after it.",
                    page.pa
                ),
            },
            None => String::new(),
        };
        if va < NEAR_NULL {
            why += " So close to 0, it may come from a null pointer.";
        }
        why
    }

    fn access_fault(&self, access: Access) -> String {
        let pa = match self.walk(access, self.value).map(|walk| walk.end) {
            Some(Ok(page)) => page.pa,
            Some(Err(wrong)) => return format!("{:x} cannot be translated: {wrong}.", self.value),
            None => self.value,
        };
        if !self.bus.is_mmio(pa) {
            return format!("There is neither memory nor a device at the physical address {pa:x}.");
        }
        match access {
            Access::Fetch => format!("{pa:x} is {}, which has no code.", device_at(pa)),
            _ => format!("{pa:x} is {}, which refuses this access.", device_at(pa)),
        }
    }

    // ------------------------------------------------------------- calls

    fn system_call(&self) -> String {
        let number = self.registers.x[17];
        // The name is that of the function that Linux has for it.
        let function = self.program.system_calls.and_then(|table| {
            let entry = table.checked_add(number.checked_mul(8)?)?;
            let pa = match self.walk(Access::Fetch, entry) {
                Some(walk) => walk.end.ok()?.pa,
                None => entry,
            };
            let name = self.program.symbols.at(self.read(pa)?)?;
            let prefixes = ["__riscv_", "sys_"];
            let short = prefixes.iter().fold(&name[..], |name, prefix| {
                name.strip_prefix(prefix).unwrap_or(name)
            });
            (!short.contains('+')).then(|| short.to_string())
        });
        match function {
            Some(name) => format!("The program asks the kernel for {name}, system call {number}."),
            None => format!("The program asks the kernel for system call {number}, as a7 says."),
        }
    }

    fn firmware_call(&self) -> String {
        let (extension, function) = (self.registers.x[17], self.registers.x[16]);
        match sbi_function(extension, function) {
            Some(name) => format!("The kernel asks the firmware for the SBI's {name}."),
            None => format!(
                "The kernel asks the firmware for function {function:#x} (a6) of the SBI's \
                 extension {extension:#x} (a7)."
            ),
        }
    }

    // --------------------------------------------------------- interrupts

    fn interrupt(&self, cause: u8) -> String {
        let clint = self.bus.device::<Clint>(CLINT_BASE);
        let now = clint.map_or(0, Clint::mtime);
        match cause {
            1 => "sip.SSIP is on. It is how the firmware passes on what another core wants.".into(),
            3 => "Another core, or this one, has set its msip in the CLINT.".into(),
            5 if self.registers.csr(MENVCFG) & MENVCFG_STCE != 0 => {
                let until = self.registers.csr(STIMECMP);
                format!("The time has got to {until:x}, which is in stimecmp. It is {now:x} now.")
            }
            5 => "mip.STIP is on, which the firmware sets when the time has come.".into(),
            7 => {
                let until = clint.map_or(0, |clint| clint.mtimecmp(self.hart));
                format!(
                    "The time has got to {until:x}, which is in this core's mtimecmp in the \
                     CLINT. It is {now:x} now."
                )
            }
            9 | 11 => {
                let context = match cause {
                    9 => PLIC_CONTEXT_S,
                    _ => PLIC_CONTEXT_M,
                };
                let plic = self.bus.device::<Plic>(PLIC_BASE);
                let source = plic.map_or(0, |plic| {
                    plic.highest_pending(self.hart * PLIC_HART_CONTEXTS + context)
                });
                let who = match source {
                    0 => return "The PLIC has nothing for this core any more.".into(),
                    UART_IRQ => ", the UART",
                    VIRTIO0_IRQ => ", the virtio disk",
                    _ => "",
                };
                format!("The PLIC has source {source}{who}, for this core to claim.")
            }
            13 => "An event counter has overflowed.".into(),
            _ => String::new(),
        }
    }

    // ----------------------------------------------- illegal instructions

    fn illegal(&self) -> String {
        const NO_FP: &str = "Floating point is off, as mstatus.FS is 0.";
        let insn = self.insn;
        let funct3 = insn >> 12 & 7;
        let fp_off = self.registers.csr(MSTATUS) & MSTATUS_FS_MASK == 0;
        if self.fetched & 0xffff == 0 {
            return "There are only zeros here, which is no instruction. The program may have run \
                    into data or empty memory."
                .into();
        }
        if !is_known(insn) {
            return "The core has no such instruction.".into();
        }
        match insn & 0x7f {
            OPCODE_SYSTEM if funct3 != 0 => {
                let addr = (insn >> 20) as u16;
                match addr {
                    FFLAGS | FRM | FCSR if fp_off => NO_FP.into(),
                    _ => self.no_csr(addr, funct3 & 3 == 1 || insn >> 15 & 31 != 0),
                }
            }
            OPCODE_SYSTEM => self.no_system(),
            OPCODE_MISC_MEM => format!(
                "menvcfg or senvcfg does not let {} mode use it.",
                self.mode()
            ),
            opcode if OPCODES_FP.contains(&opcode) && !fp_off => {
                "Its rounding mode, or the one in frm, is reserved.".into()
            }
            opcode
                if OPCODES_FP.contains(&opcode)
                    || matches!(opcode, OPCODE_LOAD_FP | OPCODE_STORE_FP) =>
            {
                NO_FP.into()
            }
            _ => "The core has no such instruction.".into(),
        }
    }

    /// By the rules of `rtl/csr.sv`.
    fn no_csr(&self, addr: u16, writes: bool) -> String {
        let name = csr_name(addr as u32);
        let privilege = self.registers.privilege;
        let needs = (addr >> 8 & 3) as u8;
        let mode = self.mode();
        match addr {
            // No mode has the number 2.
            _ if needs > privilege && needs != 2 => {
                let needs = self::mode(needs).to_lowercase();
                format!("{name} is for {needs} mode, and this is {mode} mode.")
            }
            _ if writes && addr >> 10 == 3 => format!("{name} can only be read."),
            SATP if self.registers.csr(MSTATUS) & MSTATUS_TVM != 0 => {
                "mstatus.TVM keeps satp for machine mode.".into()
            }
            STIMECMP if privilege != MACHINE => {
                "menvcfg.STCE or mcounteren.TM does not let supervisor mode use stimecmp.".into()
            }
            CYCLE..=HPMCOUNTER31 if privilege != MACHINE => {
                let bit = addr - CYCLE;
                match self.registers.csr(MCOUNTEREN) >> bit & 1 {
                    0 => format!("Bit {bit} of mcounteren does not let {mode} mode read {name}."),
                    _ => format!("Bit {bit} of scounteren does not let user mode read {name}."),
                }
            }
            _ => format!("The core has no CSR {name}."),
        }
    }

    /// Instructions for the kernel or the firmware.
    fn no_system(&self) -> String {
        const SRET: u32 = 0x1020_0073;
        const MRET: u32 = 0x3020_0073;
        const WFI: u32 = 0x1050_0073;
        let mode = self.mode();
        match (self.insn, self.registers.privilege) {
            (MRET, _) => format!("It is for machine mode, and this is {mode} mode."),
            (_, USER) => "It is for the kernel, and this is user mode.".into(),
            (SRET, _) => "mstatus.TSR keeps it for machine mode.".into(),
            (WFI, _) => "mstatus.TW keeps it for machine mode.".into(),
            _ => "mstatus.TVM keeps it for machine mode.".into(),
        }
    }
}

fn device_at(pa: u64) -> &'static str {
    if (UART_BASE..UART_BASE + UART_SIZE).contains(&pa) {
        "the UART"
    } else if (VIRTIO0_BASE..VIRTIO0_BASE + VIRTIO0_SIZE).contains(&pa) {
        "the virtio disk"
    } else {
        "a device"
    }
}

/// As the RISC-V Supervisor Binary Interface calls it.
fn sbi_function(extension: u64, function: u64) -> Option<String> {
    let (extension, functions): (_, &[&str]) = match extension {
        // Those of the first version have no functions.
        0..=8 => {
            let names = [
                "set_timer",
                "console_putchar",
                "console_getchar",
                "clear_ipi",
                "send_ipi",
                "remote_fence_i",
                "remote_sfence_vma",
                "remote_sfence_vma_asid",
                "shutdown",
            ];
            return Some(format!("{} (legacy)", names[extension as usize]));
        }
        0x10 => (
            "BASE",
            &[
                "get_spec_version",
                "get_impl_id",
                "get_impl_version",
                "probe_extension",
                "get_mvendorid",
                "get_marchid",
                "get_mimpid",
            ],
        ),
        0x5449_4d45 => ("TIME", &["set_timer"]),
        0x73_5049 => ("IPI", &["send_ipi"]),
        0x5246_4e43 => (
            "RFENCE",
            &[
                "remote_fence_i",
                "remote_sfence_vma",
                "remote_sfence_vma_asid",
            ],
        ),
        0x48_534d => (
            "HSM",
            &["hart_start", "hart_stop", "hart_get_status", "hart_suspend"],
        ),
        0x5352_5354 => ("SRST", &["system_reset"]),
        0x4442_434e => (
            "DBCN",
            &["console_write", "console_read", "console_write_byte"],
        ),
        0x50_4d55 => (
            "PMU",
            &[
                "num_counters",
                "counter_get_info",
                "counter_config_matching",
                "counter_start",
                "counter_stop",
                "counter_fw_read",
            ],
        ),
        _ => return None,
    };
    let name = functions.get(function as usize)?;
    Some(format!("{name} (extension {extension})"))
}
