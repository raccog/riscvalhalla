// Unprivileged floating-point CSRs
pub const FFLAGS: u16 = 0x001;
pub const FRM: u16 = 0x002;
pub const FCSR: u16 = 0x003;

pub const FFLAGS_NX: u64 = 1 << 0;
pub const FFLAGS_UF: u64 = 1 << 1;
pub const FFLAGS_OF: u64 = 1 << 2;
pub const FFLAGS_DZ: u64 = 1 << 3;
pub const FFLAGS_NV: u64 = 1 << 4;
pub const FFLAGS_MASK: u64 = 0x1f;
pub const FRM_SHIFT: u32 = 5;
pub const FRM_MASK: u64 = 0x7;
pub const FCSR_MASK: u64 = (FRM_MASK << FRM_SHIFT) | FFLAGS_MASK;

// Machine information registers
pub const MVENDORID: u16 = 0xf11;
pub const MARCHID: u16 = 0xf12;
pub const MIMPID: u16 = 0xf13;
pub const MHARTID: u16 = 0xf14;
pub const MCONFIGPTR: u16 = 0xf15;

// Machine trap setup & handling
pub const MSTATUS: u16 = 0x300;
pub const MISA: u16 = 0x301;
pub const MEDELEG: u16 = 0x302;
pub const MIDELEG: u16 = 0x303;
pub const MIE: u16 = 0x304;
pub const MTVEC: u16 = 0x305;
pub const MCOUNTEREN: u16 = 0x306;
pub const MENVCFG: u16 = 0x30a;
pub const MCOUNTINHIBIT: u16 = 0x320;
pub const MHPMEVENT3: u16 = 0x323;
pub const MHPMEVENT4: u16 = 0x324;
pub const MHPMEVENT31: u16 = 0x33f;
pub const MSCRATCH: u16 = 0x340;
pub const MEPC: u16 = 0x341;
pub const MCAUSE: u16 = 0x342;
pub const MTVAL: u16 = 0x343;
pub const MIP: u16 = 0x344;
pub const MCYCLE: u16 = 0xb00;
pub const MINSTRET: u16 = 0xb02;
pub const MHPMCOUNTER3: u16 = 0xb03;
pub const MHPMCOUNTER4: u16 = 0xb04;
pub const MHPMCOUNTER31: u16 = 0xb1f;

// Supervisor trap setup, handling & translation
pub const SSTATUS: u16 = 0x100;
pub const SIE: u16 = 0x104;
pub const STVEC: u16 = 0x105;
pub const SCOUNTEREN: u16 = 0x106;
pub const SENVCFG: u16 = 0x10a;
pub const SSCRATCH: u16 = 0x140;
pub const SEPC: u16 = 0x141;
pub const SCAUSE: u16 = 0x142;
pub const STVAL: u16 = 0x143;
pub const SIP: u16 = 0x144;
pub const STIMECMP: u16 = 0x14d;
pub const SATP: u16 = 0x180;
// Zimt and Svatag. The draft has no numbers for these yet, so they are in the
// space for custom CSRs, where nothing standard can ever collide with them.
pub const SVITTU: u16 = 0x5c0;
pub const SENVMTAGEXCLUDE0: u16 = 0x5c1;
pub const SENVMTAGEXCLUDE1: u16 = 0x5c2;
pub const SCOUNTOVF: u16 = 0xda0;

// Unprivileged counters
pub const CYCLE: u16 = 0xc00;
pub const TIME: u16 = 0xc01;
pub const INSTRET: u16 = 0xc02;
pub const HPMCOUNTER3: u16 = 0xc03;
pub const HPMCOUNTER31: u16 = 0xc1f;
/// How many hpmcounters count, from `hpmcounter3`, as in the RTL. The others are zero.
pub const HPM_COUNT: u16 = 2;
pub(super) const HPM_CSRS: u16 = HPMCOUNTER31 - HPMCOUNTER3 + 1;

pub const MHPMEVENT_OF: u64 = 1 << 63;
pub const MHPMEVENT_MINH: u64 = 1 << 62;
pub const MHPMEVENT_SINH: u64 = 1 << 61;
pub const MHPMEVENT_UINH: u64 = 1 << 60;
pub(super) const MHPMEVENT_CONTROL: u64 =
    MHPMEVENT_OF | MHPMEVENT_MINH | MHPMEVENT_SINH | MHPMEVENT_UINH;
// Sscofpmf leaves the low 56 bits implementation-defined, and without H, VSINH and
// VUINH are read-only zero.
pub const MHPMEVENT_SELECTOR: u64 = (1 << 56) - 1;
pub const HPM_CYCLES: u64 = 1;
pub const HPM_INSTRET: u64 = 2;

// Debug trigger registers
pub const TSELECT: u16 = 0x7a0;
pub const TDATA1: u16 = 0x7a1;
pub const TDATA2: u16 = 0x7a2;

pub const SATP_MODE_SHIFT: u32 = 60;
pub const SATP_MODE_BARE: u64 = 0;
pub const SATP_MODE_SV39: u64 = 8;
pub const SATP_ASID_SHIFT: u32 = 44;
pub const SATP_ASID_MASK: u64 = 0xffff << SATP_ASID_SHIFT;
pub const SATP_PPN_MASK: u64 = 0x0fff_ffff_ffff;
// 16-bit ASID matches sail_riscv_sim and tags non-global TLB entries.
pub const SATP_WRITE_MASK: u64 = (0xf << SATP_MODE_SHIFT) | SATP_ASID_MASK | SATP_PPN_MASK;

// Sv39 parameters
pub const PAGE_SHIFT: u32 = 12;
pub const PAGE_LEVELS: u64 = 3;
pub const PAGE_VPN_BITS: u64 = 9;
pub const PAGE_VPN_MASK: u64 = (1 << PAGE_VPN_BITS) - 1;
pub const PAGE_SIZE: u64 = 4096;

// Sv39 PTE flags
pub const PTE_SIZE: u64 = 8;
pub const PTE_V: u64 = 1;
pub const PTE_R: u64 = 1 << 1;
pub const PTE_W: u64 = 1 << 2;
pub const PTE_X: u64 = 1 << 3;
pub const PTE_U: u64 = 1 << 4;
pub const PTE_G: u64 = 1 << 5;
pub const PTE_A: u64 = 1 << 6;
pub const PTE_D: u64 = 1 << 7;
pub const PTE_PBMT_SHIFT: u32 = 61;
pub const PTE_PBMT_MASK: u64 = 0b11 << PTE_PBMT_SHIFT;
pub const PTE_PBMT_PMA: u64 = 0b00;
pub const PTE_PBMT_NC: u64 = 0b01;
pub const PTE_PBMT_IO: u64 = 0b10;
pub const PTE_PBMT_RESERVED: u64 = 0b11;
pub const PTE_N: u64 = 1 << 63;
pub const PTE_RESERVED_MASK: u64 = 0x1fc0_0000_0000_0000; // bits 60:54
/// Zimt's bit in a leaf. The draft does not say which; this is the highest that no
/// other extension uses.
pub const PTE_MTAG: u64 = 1 << 58;
pub const NAPOT_64K_PPN_MASK: u64 = 0b1111;
pub const NAPOT_64K_PPN_ENCODING: u64 = 0b1000;
pub const PTE_PPN_SHIFT: u64 = 10;
pub const PTE_PPN_MASK: u64 = 0xfffffffffff;

pub const MSTATUS_SIE_SHIFT: u32 = 1;
pub const MSTATUS_SIE: u64 = 1 << MSTATUS_SIE_SHIFT;
pub const MSTATUS_MIE_SHIFT: u32 = 3;
pub const MSTATUS_MIE: u64 = 1 << MSTATUS_MIE_SHIFT;
pub const MSTATUS_SPIE_SHIFT: u32 = 5;
pub const MSTATUS_SPIE: u64 = 1 << MSTATUS_SPIE_SHIFT;
pub const MSTATUS_MPIE_SHIFT: u32 = 7;
pub const MSTATUS_MPIE: u64 = 1 << MSTATUS_MPIE_SHIFT;
pub const MSTATUS_SPP_SHIFT: u32 = 8;
pub const MSTATUS_SPP: u64 = 1 << MSTATUS_SPP_SHIFT;
pub const MSTATUS_MPP_SHIFT: u32 = 11;
pub const MSTATUS_MPP_MASK: u64 = 0b11 << MSTATUS_MPP_SHIFT;
pub const MSTATUS_FS_SHIFT: u32 = 13;
pub const MSTATUS_FS_MASK: u64 = 0b11 << MSTATUS_FS_SHIFT;
pub const MSTATUS_FS_OFF: u64 = 0b00 << MSTATUS_FS_SHIFT;
pub const MSTATUS_FS_INITIAL: u64 = 0b01 << MSTATUS_FS_SHIFT;
pub const MSTATUS_FS_CLEAN: u64 = 0b10 << MSTATUS_FS_SHIFT;
pub const MSTATUS_FS_DIRTY: u64 = 0b11 << MSTATUS_FS_SHIFT;
pub const MSTATUS_MPRV_SHIFT: u32 = 17;
pub const MSTATUS_MPRV: u64 = 1 << MSTATUS_MPRV_SHIFT;
pub const MSTATUS_SUM_SHIFT: u32 = 18;
pub const MSTATUS_SUM: u64 = 1 << MSTATUS_SUM_SHIFT;
pub const MSTATUS_MXP_SHIFT: u32 = 19;
pub const MSTATUS_MXR: u64 = 1 << MSTATUS_MXP_SHIFT;
/// Zimt: accesses under MPRV are not checked. M-mode sets it when it makes one in
/// place of an instruction from a page that is exempt.
pub const MSTATUS_MTAG_I: u64 = 1 << 40;
pub const MSTATUS_TVM_SHIFT: u32 = 20;
pub const MSTATUS_TVM: u64 = 1 << MSTATUS_TVM_SHIFT;
pub const MSTATUS_TW_SHIFT: u32 = 21;
pub const MSTATUS_TW: u64 = 1 << MSTATUS_TW_SHIFT;
pub const MSTATUS_TSR_SHIFT: u32 = 22;
pub const MSTATUS_TSR: u64 = 1 << MSTATUS_TSR_SHIFT;
pub const MSTATUS_UXL_SHIFT: u32 = 32;
pub const MSTATUS_UXL_MASK: u64 = 0b11 << MSTATUS_UXL_SHIFT;
pub const MSTATUS_SXL_SHIFT: u32 = 34;
pub const MSTATUS_SXL_MASK: u64 = 0b11 << MSTATUS_SXL_SHIFT;
pub const MSTATUS_SD_SHIFT: u32 = 63;
pub const MSTATUS_SD: u64 = 1 << MSTATUS_SD_SHIFT;

// S-mode and U-mode are 64-bit only, so SXL and UXL are read-only 2.
pub const MSTATUS_RESET: u64 = (2 << MSTATUS_SXL_SHIFT) | (2 << MSTATUS_UXL_SHIFT);
pub const SSTATUS_WRITE_MASK: u64 =
    MSTATUS_SIE | MSTATUS_SPIE | MSTATUS_SPP | MSTATUS_FS_MASK | MSTATUS_SUM | MSTATUS_MXR;
pub const SSTATUS_READ_MASK: u64 = SSTATUS_WRITE_MASK | MSTATUS_UXL_MASK | MSTATUS_SD;
pub const MSTATUS_WRITE_MASK: u64 = SSTATUS_WRITE_MASK
    | MSTATUS_MIE
    | MSTATUS_MPIE
    | MSTATUS_MPP_MASK
    | MSTATUS_MPRV
    | MSTATUS_TVM
    | MSTATUS_TW
    | MSTATUS_TSR;
pub const MSTATUS_READ_MASK: u64 =
    MSTATUS_WRITE_MASK | MSTATUS_UXL_MASK | MSTATUS_SXL_MASK | MSTATUS_SD;

// Bit 11 (MEcall) is never delegatable to S-mode; mask matches config/riscvalhalla-rv64gc/sail.json.
pub const MEDELEG_MASK: u64 = 0x0000_0000_000c_b3ff;
pub const MIP_SSIP: u64 = 1 << 1;
pub const MIP_MSIP: u64 = 1 << 3;
pub const MIP_STIP: u64 = 1 << 5;
pub const MIP_MTIP: u64 = 1 << 7;
pub const MIP_SEIP: u64 = 1 << 9;
pub const MIP_MEIP: u64 = 1 << 11;
pub const MIP_LCOFIP: u64 = 1 << 13;
pub const S_INT_MASK: u64 = MIP_SSIP | MIP_STIP | MIP_SEIP | MIP_LCOFIP;
pub const ALL_INT_MASK: u64 = S_INT_MASK | MIP_MSIP | MIP_MTIP | MIP_MEIP;
pub const HW_MIP_MASK: u64 = MIP_MSIP | MIP_MTIP | MIP_SEIP | MIP_MEIP;
pub const SIP_WRITE_MASK: u64 = MIP_SSIP | MIP_LCOFIP;
pub(super) const HPM_MASK: u64 = ((1 << HPM_COUNT) - 1) << 3;
pub const COUNTEREN_MASK: u64 = HPM_MASK | 0b111;
// Bit 1 of mcountinhibit is hardwired to 0 because time cannot be inhibited.
pub const MCOUNTINHIBIT_MASK: u64 = COUNTEREN_MASK & !0b10;
pub const MENVCFG_FIOM: u64 = 1 << 0;
pub const ENVCFG_CBIE_SHIFT: u32 = 4;
pub const ENVCFG_CBIE_MASK: u64 = 0b11 << ENVCFG_CBIE_SHIFT;
pub const ENVCFG_CBIE_RESERVED: u64 = 0b10;
pub const ENVCFG_CBCFE: u64 = 1 << 6;
pub const ENVCFG_CBZE: u64 = 1 << 7;
pub const ENVCFG_WRITE_MASK: u64 = MENVCFG_FIOM | ENVCFG_CBIE_MASK | ENVCFG_CBCFE | ENVCFG_CBZE;
pub const SENVCFG_PMM_SHIFT: u32 = 32;
pub const SENVCFG_PMM_MASK: u64 = 0b11 << SENVCFG_PMM_SHIFT;
pub const SENVCFG_PMM_RESERVED: u64 = 0b01 << SENVCFG_PMM_SHIFT;
pub const SENVCFG_PMM_7: u64 = 0b10 << SENVCFG_PMM_SHIFT;
pub const SENVCFG_PMM_16: u64 = 0b11 << SENVCFG_PMM_SHIFT;
/// Zimt: whether U-mode's tags are checked, and their width.
pub const SENVCFG_MT_MODE_MASK: u64 = 0b11 << 34;
pub const SENVCFG_MT_MODE_4: u64 = 0b10 << 34;
pub const SENVCFG_WRITE_MASK: u64 = ENVCFG_WRITE_MASK | SENVCFG_PMM_MASK;
pub const MENVCFG_PBMTE: u64 = 1 << 62;
pub const MENVCFG_STCE: u64 = 1 << 63;
pub const MENVCFG_WRITE_MASK: u64 = ENVCFG_WRITE_MASK | MENVCFG_PBMTE | MENVCFG_STCE;

/// A bit for each 4-bit tag.
pub const TAG_EXCLUSION_MASK: u64 = 0xffff;

pub const MISA_64: u64 = 2 << 62;
pub const MISA_A: u64 = 1 << 0;
pub const MISA_B: u64 = 1 << 1;
pub const MISA_C: u64 = 1 << 2;
pub const MISA_D: u64 = 1 << 3;
pub const MISA_F: u64 = 1 << 5;
pub const MISA_I: u64 = 1 << 8;
pub const MISA_M: u64 = 1 << 12;
pub const MISA_S: u64 = 1 << 18;
pub const MISA_U: u64 = 1 << 20;
pub const MISA_VAL: u64 =
    MISA_64 | MISA_A | MISA_B | MISA_C | MISA_D | MISA_F | MISA_I | MISA_M | MISA_S | MISA_U;
