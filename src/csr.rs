use std::collections::BTreeMap;

use crate::isa::IsaSubset;
use crate::regs::{VLEN, VLEN_BYTES};
use crate::trap::{Exception, Trap};

pub const CSR_REGS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Privilege {
    User = 0b00,
    Supervisor = 0b01,
    Machine = 0b11,
}

impl Privilege {
    pub fn from_bits(bits: u64) -> Option<Self> {
        match bits & 0b11 {
            0b00 => Some(Self::User),
            0b01 => Some(Self::Supervisor),
            0b11 => Some(Self::Machine),
            _ => None,
        }
    }
}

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

pub const VSTART: u16 = 0x008;
pub const VXSAT: u16 = 0x009;
pub const VXRM: u16 = 0x00a;
pub const VCSR: u16 = 0x00f;
pub const VL: u16 = 0xc20;
pub const VTYPE: u16 = 0xc21;
pub const VLENB: u16 = 0xc22;
pub const VTYPE_VILL: u64 = 1 << 63;
pub const VSTART_MASK: u64 = VLEN as u64 - 1;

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
pub const MSTATEEN0: u16 = 0x30c;
pub const MSTATEEN1: u16 = 0x30d;
pub const MSTATEEN2: u16 = 0x30e;
pub const MSTATEEN3: u16 = 0x30f;
pub const MCOUNTINHIBIT: u16 = 0x320;
pub const MHPMEVENT3: u16 = 0x323;
pub const MHPMEVENT4: u16 = 0x324;
pub const MHPMEVENT31: u16 = 0x33f;
pub const MSCRATCH: u16 = 0x340;
pub const MEPC: u16 = 0x341;
pub const MCAUSE: u16 = 0x342;
pub const MTVAL: u16 = 0x343;
pub const MIP: u16 = 0x344;
pub const MTINST: u16 = 0x34a;
pub const MTVAL2: u16 = 0x34b;
pub const MCYCLE: u16 = 0xb00;
pub const MINSTRET: u16 = 0xb02;
pub const MHPMCOUNTER3: u16 = 0xb03;
pub const MHPMCOUNTER4: u16 = 0xb04;
pub const MHPMCOUNTER31: u16 = 0xb1f;

// Hypervisor trap setup, handling, configuration & G-stage translation
pub const HSTATUS: u16 = 0x600;
pub const HEDELEG: u16 = 0x602;
pub const HIDELEG: u16 = 0x603;
pub const HIE: u16 = 0x604;
pub const HTIMEDELTA: u16 = 0x605;
pub const HCOUNTEREN: u16 = 0x606;
pub const HGEIE: u16 = 0x607;
pub const HENVCFG: u16 = 0x60a;
pub const HSTATEEN0: u16 = 0x60c;
pub const HSTATEEN1: u16 = 0x60d;
pub const HSTATEEN2: u16 = 0x60e;
pub const HSTATEEN3: u16 = 0x60f;
pub const HTVAL: u16 = 0x643;
pub const HIP: u16 = 0x644;
pub const HVIP: u16 = 0x645;
pub const HTINST: u16 = 0x64a;
pub const HGATP: u16 = 0x680;
pub const HGEIP: u16 = 0xe12;

// Virtual supervisor trap setup, handling & VS-stage translation
pub const VSSTATUS: u16 = 0x200;
pub const VSIE: u16 = 0x204;
pub const VSTVEC: u16 = 0x205;
pub const VSSCRATCH: u16 = 0x240;
pub const VSEPC: u16 = 0x241;
pub const VSCAUSE: u16 = 0x242;
pub const VSTVAL: u16 = 0x243;
pub const VSIP: u16 = 0x244;
pub const VSTIMECMP: u16 = 0x24d;
pub const VSATP: u16 = 0x280;

// Supervisor trap setup, handling & translation
pub const SSTATUS: u16 = 0x100;
pub const SIE: u16 = 0x104;
pub const STVEC: u16 = 0x105;
pub const SCOUNTEREN: u16 = 0x106;
pub const SENVCFG: u16 = 0x10a;
pub const SSTATEEN0: u16 = 0x10c;
pub const SSTATEEN1: u16 = 0x10d;
pub const SSTATEEN2: u16 = 0x10e;
pub const SSTATEEN3: u16 = 0x10f;
pub const SSCRATCH: u16 = 0x140;
pub const SEPC: u16 = 0x141;
pub const SCAUSE: u16 = 0x142;
pub const STVAL: u16 = 0x143;
pub const SIP: u16 = 0x144;
pub const STIMECMP: u16 = 0x14d;
pub const SATP: u16 = 0x180;
pub const SCOUNTOVF: u16 = 0xda0;

// Physical Memory Protection CSRs (RV64 uses even pmpcfg0..pmpcfg14)
pub const PMPCFG0: u16 = 0x3a0;
pub const PMPCFG14: u16 = 0x3ae;
pub const PMPADDR0: u16 = 0x3b0;
pub const PMPADDR63: u16 = 0x3ef;
pub const PMP_COUNT: u16 = 64;
pub const PMPADDR_MASK: u64 = 0x003f_ffff_ffff_ffff;

pub const PMPCFG_R: u8 = 1 << 0;
pub const PMPCFG_W: u8 = 1 << 1;
pub const PMPCFG_X: u8 = 1 << 2;
pub const PMPCFG_A_MASK: u8 = 0b11 << 3;
pub const PMPCFG_A_OFF: u8 = 0b00 << 3;
pub const PMPCFG_A_TOR: u8 = 0b01 << 3;
pub const PMPCFG_A_NA4: u8 = 0b10 << 3;
pub const PMPCFG_A_NAPOT: u8 = 0b11 << 3;
pub const PMPCFG_L: u8 = 1 << 7;
// Bits 6:5 of each pmpcfg byte are WPRI (hardwired to zero).
const PMPCFG_BYTE_MASK: u8 = 0x9f;

// Unprivileged counters
pub const CYCLE: u16 = 0xc00;
pub const TIME: u16 = 0xc01;
pub const INSTRET: u16 = 0xc02;
pub const HPMCOUNTER3: u16 = 0xc03;
pub const HPMCOUNTER31: u16 = 0xc1f;
pub const HPM_COUNT: u16 = 29;

pub const MHPMEVENT_OF: u64 = 1 << 63;
pub const MHPMEVENT_MINH: u64 = 1 << 62;
pub const MHPMEVENT_SINH: u64 = 1 << 61;
pub const MHPMEVENT_UINH: u64 = 1 << 60;
pub const MHPMEVENT_VSINH: u64 = 1 << 59;
pub const MHPMEVENT_VUINH: u64 = 1 << 58;
const MHPMEVENT_CONTROL: u64 = MHPMEVENT_OF
    | MHPMEVENT_MINH
    | MHPMEVENT_SINH
    | MHPMEVENT_UINH
    | MHPMEVENT_VSINH
    | MHPMEVENT_VUINH;
// Sscofpmf leaves the low 56 bits implementation-defined.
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

// G-stage translation (hgatp): Bare or Sv39x4, 14-bit VMID, 16 KiB aligned root (PPN[1:0]=0).
pub const HGATP_MODE_SHIFT: u32 = 60;
pub const HGATP_MODE_BARE: u64 = 0;
pub const HGATP_MODE_SV39X4: u64 = 8;
pub const HGATP_VMID_SHIFT: u32 = 44;
pub const HGATP_VMID_MASK: u64 = 0x3fff << HGATP_VMID_SHIFT;
pub const HGATP_PPN_MASK: u64 = 0x0fff_ffff_fffc;
pub const HGATP_WRITE_MASK: u64 = (0xf << HGATP_MODE_SHIFT) | HGATP_VMID_MASK | HGATP_PPN_MASK;
pub const SV39X4_GPA_BITS: u32 = 41;
pub const SV39X4_ROOT_VPN_BITS: u64 = 11;
pub const SV39X4_ROOT_VPN_MASK: u64 = (1 << SV39X4_ROOT_VPN_BITS) - 1;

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
pub const MSTATUS_VS_SHIFT: u32 = 9;
pub const MSTATUS_VS_MASK: u64 = 3 << MSTATUS_VS_SHIFT;
pub const MSTATUS_VS_OFF: u64 = 0;
pub const MSTATUS_VS_INITIAL: u64 = 1 << MSTATUS_VS_SHIFT;
pub const MSTATUS_VS_CLEAN: u64 = 2 << MSTATUS_VS_SHIFT;
pub const MSTATUS_VS_DIRTY: u64 = 3 << MSTATUS_VS_SHIFT;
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
pub const MSTATUS_GVA_SHIFT: u32 = 38;
pub const MSTATUS_GVA: u64 = 1 << MSTATUS_GVA_SHIFT;
pub const MSTATUS_MPV_SHIFT: u32 = 39;
pub const MSTATUS_MPV: u64 = 1 << MSTATUS_MPV_SHIFT;
pub const MSTATUS_SD_SHIFT: u32 = 63;
pub const MSTATUS_SD: u64 = 1 << MSTATUS_SD_SHIFT;

// S-mode and U-mode are 64-bit only, so SXL and UXL are read-only 2.
pub const MSTATUS_RESET: u64 = (2 << MSTATUS_SXL_SHIFT) | (2 << MSTATUS_UXL_SHIFT);
pub const VSSTATUS_RESET: u64 = 2 << MSTATUS_UXL_SHIFT;
pub const SSTATUS_WRITE_MASK: u64 = MSTATUS_SIE
    | MSTATUS_SPIE
    | MSTATUS_SPP
    | MSTATUS_VS_MASK
    | MSTATUS_FS_MASK
    | MSTATUS_SUM
    | MSTATUS_MXR;
pub const SSTATUS_READ_MASK: u64 = SSTATUS_WRITE_MASK | MSTATUS_UXL_MASK | MSTATUS_SD;
pub const MSTATUS_WRITE_MASK: u64 = SSTATUS_WRITE_MASK
    | MSTATUS_MIE
    | MSTATUS_MPIE
    | MSTATUS_MPP_MASK
    | MSTATUS_MPRV
    | MSTATUS_TVM
    | MSTATUS_TW
    | MSTATUS_TSR
    | MSTATUS_GVA
    | MSTATUS_MPV;
pub const MSTATUS_READ_MASK: u64 =
    MSTATUS_WRITE_MASK | MSTATUS_UXL_MASK | MSTATUS_SXL_MASK | MSTATUS_SD;

// hstatus fields (RV64, little-endian only, GEILEN=0 -> VSBE=0, VGEIN=0, VSXL=2).
pub const HSTATUS_GVA_SHIFT: u32 = 6;
pub const HSTATUS_GVA: u64 = 1 << HSTATUS_GVA_SHIFT;
pub const HSTATUS_SPV_SHIFT: u32 = 7;
pub const HSTATUS_SPV: u64 = 1 << HSTATUS_SPV_SHIFT;
pub const HSTATUS_SPVP_SHIFT: u32 = 8;
pub const HSTATUS_SPVP: u64 = 1 << HSTATUS_SPVP_SHIFT;
pub const HSTATUS_HU_SHIFT: u32 = 9;
pub const HSTATUS_HU: u64 = 1 << HSTATUS_HU_SHIFT;
pub const HSTATUS_VTVM_SHIFT: u32 = 20;
pub const HSTATUS_VTVM: u64 = 1 << HSTATUS_VTVM_SHIFT;
pub const HSTATUS_VTW_SHIFT: u32 = 21;
pub const HSTATUS_VTW: u64 = 1 << HSTATUS_VTW_SHIFT;
pub const HSTATUS_VTSR_SHIFT: u32 = 22;
pub const HSTATUS_VTSR: u64 = 1 << HSTATUS_VTSR_SHIFT;
pub const HSTATUS_VSXL_SHIFT: u32 = 32;
pub const HSTATUS_VSXL_MASK: u64 = 0b11 << HSTATUS_VSXL_SHIFT;
pub const HSTATUS_HUPMM_SHIFT: u32 = 48;
pub const HSTATUS_HUPMM_MASK: u64 = 0b11 << HSTATUS_HUPMM_SHIFT;
pub const HSTATUS_HUPMM_RESERVED: u64 = 0b01 << HSTATUS_HUPMM_SHIFT;
pub const HSTATUS_HUPMM_7: u64 = 0b10 << HSTATUS_HUPMM_SHIFT;
pub const HSTATUS_HUPMM_16: u64 = 0b11 << HSTATUS_HUPMM_SHIFT;
pub const HSTATUS_RESET: u64 = 2 << HSTATUS_VSXL_SHIFT;
pub const HSTATUS_WRITE_MASK: u64 = HSTATUS_GVA
    | HSTATUS_SPV
    | HSTATUS_SPVP
    | HSTATUS_HU
    | HSTATUS_VTVM
    | HSTATUS_VTW
    | HSTATUS_VTSR
    | HSTATUS_HUPMM_MASK;
pub const HSTATUS_READ_MASK: u64 = HSTATUS_WRITE_MASK | HSTATUS_VSXL_MASK;

// Bit 11 (MEcall) is never delegatable to S/HS-mode; with H, bits 10 (VSEcall)
// and 20..=23 (guest-page faults and virtual instruction) are also delegatable.
pub const MEDELEG_MASK: u64 = 0x0000_0000_00fc_b7ff;
// Hypervisor exception delegation to VS-mode: bits 9, 10, 11, and 20..=23 are
// never delegatable to VS-mode (Priv Spec 21.2.2).
pub const HEDELEG_MASK: u64 = 0x0000_0000_0000_b1ff;
pub const MIP_SSIP: u64 = 1 << 1;
pub const MIP_VSSIP: u64 = 1 << 2;
pub const MIP_MSIP: u64 = 1 << 3;
pub const MIP_STIP: u64 = 1 << 5;
pub const MIP_VSTIP: u64 = 1 << 6;
pub const MIP_MTIP: u64 = 1 << 7;
pub const MIP_SEIP: u64 = 1 << 9;
pub const MIP_VSEIP: u64 = 1 << 10;
pub const MIP_MEIP: u64 = 1 << 11;
pub const MIP_SGEIP: u64 = 1 << 12;
pub const MIP_LCOFIP: u64 = 1 << 13;
pub const S_INT_MASK: u64 = MIP_SSIP | MIP_STIP | MIP_SEIP | MIP_LCOFIP;
pub const VS_INT_MASK: u64 = MIP_VSSIP | MIP_VSTIP | MIP_VSEIP;
// With H and GEILEN=0, VS-level interrupts (bits 10, 6, 2) are read-only 1 in
// mideleg while SGEI (bit 12) is read-only 0.
pub const MIDELEG_RO_ONE: u64 = VS_INT_MASK;
pub const MIDELEG_READ_MASK: u64 = S_INT_MASK | MIDELEG_RO_ONE;
pub const ALL_INT_MASK: u64 = S_INT_MASK | VS_INT_MASK | MIP_MSIP | MIP_MTIP | MIP_MEIP;
pub const HW_MIP_MASK: u64 = MIP_MSIP | MIP_MTIP | MIP_SEIP | MIP_MEIP;
// Only SSIP/STIP/SEIP/LCOFIP and VSSIP are software-writable via mip; VSTIP and
// VSEIP are read-only in mip/hip and written through hvip.
pub const MIP_WRITE_MASK: u64 = S_INT_MASK | MIP_VSSIP;
pub const SIP_WRITE_MASK: u64 = MIP_SSIP | MIP_LCOFIP;
pub const HIP_WRITE_MASK: u64 = MIP_VSSIP;
// Bit 1 of mcountinhibit is hardwired to 0 because time cannot be inhibited.
pub const COUNTEREN_MASK: u64 = 0xffff_ffff;
pub const MCOUNTINHIBIT_MASK: u64 = 0xffff_fffd;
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
pub const SENVCFG_WRITE_MASK: u64 = ENVCFG_WRITE_MASK | SENVCFG_PMM_MASK;
pub const MENVCFG_ADUE: u64 = 1 << 61;
pub const MENVCFG_PBMTE: u64 = 1 << 62;
pub const MENVCFG_STCE: u64 = 1 << 63;
pub const MENVCFG_WRITE_MASK: u64 =
    ENVCFG_WRITE_MASK | MENVCFG_ADUE | MENVCFG_PBMTE | MENVCFG_STCE;
pub const HENVCFG_MENVCFG_DEP: u64 = MENVCFG_ADUE | MENVCFG_PBMTE | MENVCFG_STCE;
pub const HENVCFG_WRITE_MASK: u64 =
    SENVCFG_WRITE_MASK | MENVCFG_ADUE | MENVCFG_PBMTE | MENVCFG_STCE;

// Smstateen/Ssstateen control bits. Bits for unimplemented state (C, Zfinx FCSR,
// Zcmt JVT, CTR, Ssqosid SRMCFG, RV32 hedelegh P1P13, Sdtrig CONTEXT, AIA/IMSIC,
// CSRIND) are read-only zero.
pub const STATEEN_ENVCFG: u64 = 1 << 62;
pub const STATEEN_SE0: u64 = 1 << 63;
pub const MSTATEEN0_WRITE_MASK: u64 = STATEEN_SE0 | STATEEN_ENVCFG;
pub const HSTATEEN0_WRITE_MASK: u64 = STATEEN_SE0 | STATEEN_ENVCFG;

pub const MISA_64: u64 = 2 << 62;
pub const MISA_A: u64 = 1 << 0;
pub const MISA_B: u64 = 1 << 1;
pub const MISA_C: u64 = 1 << 2;
pub const MISA_D: u64 = 1 << 3;
pub const MISA_F: u64 = 1 << 5;
pub const MISA_H: u64 = 1 << 7;
pub const MISA_I: u64 = 1 << 8;
pub const MISA_M: u64 = 1 << 12;
pub const MISA_S: u64 = 1 << 18;
pub const MISA_U: u64 = 1 << 20;
pub const MISA_V: u64 = 1 << 21;
pub const MISA_VAL: u64 = MISA_64
    | MISA_A
    | MISA_B
    | MISA_C
    | MISA_D
    | MISA_F
    | MISA_H
    | MISA_I
    | MISA_M
    | MISA_S
    | MISA_U
    | MISA_V;

fn legalize_mhpmevent(_old: u64, written: u64) -> u64 {
    let selector = written & MHPMEVENT_SELECTOR;
    match selector {
        HPM_CYCLES | HPM_INSTRET => (written & MHPMEVENT_CONTROL) | selector,
        _ => written & MHPMEVENT_CONTROL,
    }
}

// satp/vsatp.MODE is WARL and rejects unsupported modes whole rather than
// coercing them, because software probes for Sv39 by writing it and reading back.
fn legalize_satp(old: u64, written: u64) -> u64 {
    let mode = written >> SATP_MODE_SHIFT;
    if mode != SATP_MODE_BARE && mode != SATP_MODE_SV39 {
        old
    } else {
        written
    }
}

// Per Priv Spec 21.2.12, an unsupported hgatp.MODE retains the previous MODE
// field while still updating VMID and PPN[43:2] (standard WARL behavior).
fn legalize_hgatp(old: u64, written: u64) -> u64 {
    let mode = written >> HGATP_MODE_SHIFT;
    if mode != HGATP_MODE_BARE && mode != HGATP_MODE_SV39X4 {
        (written & !(0xf << HGATP_MODE_SHIFT)) | (old & (0xf << HGATP_MODE_SHIFT))
    } else {
        written
    }
}

fn legalize_hstatus(old: u64, written: u64) -> u64 {
    if written & HSTATUS_HUPMM_MASK == HSTATUS_HUPMM_RESERVED {
        (written & !HSTATUS_HUPMM_MASK) | (old & HSTATUS_HUPMM_MASK)
    } else {
        written
    }
}

// MPP is a 2-bit WARL field; 0b10 is reserved and must not be stored.
fn legalize_mstatus(old: u64, written: u64) -> u64 {
    let mpp = (written & MSTATUS_MPP_MASK) >> MSTATUS_MPP_SHIFT;
    if Privilege::from_bits(mpp).is_none() {
        (written & !MSTATUS_MPP_MASK) | (old & MSTATUS_MPP_MASK)
    } else {
        written
    }
}

// Direct (0) and Vectored (1) are the only supported trap-vector modes; writing
// a reserved mode retains the previous mode bits.
fn legalize_tvec(old: u64, written: u64) -> u64 {
    if (written & 0b11) >= 2 {
        (written & !0b11) | (old & 0b11)
    } else {
        written
    }
}

// CBIE (bits 5:4) is WARL; writing reserved 0b10 clears it to 0b00
// (matching `xenvcfg_cbie: "Xenvcfg_ClearPermissions"` in sail.json).
fn legalize_envcfg(_old: u64, written: u64) -> u64 {
    if ((written & ENVCFG_CBIE_MASK) >> ENVCFG_CBIE_SHIFT) == ENVCFG_CBIE_RESERVED {
        written & !ENVCFG_CBIE_MASK
    } else {
        written
    }
}

fn legalize_senvcfg(old: u64, written: u64) -> u64 {
    let written = legalize_envcfg(old, written);
    // Sail retains the previous PMM for reserved encoding 01.
    if written & SENVCFG_PMM_MASK == SENVCFG_PMM_RESERVED {
        (written & !SENVCFG_PMM_MASK) | (old & SENVCFG_PMM_MASK)
    } else {
        written
    }
}

// Per Priv Spec 3.7.1, locked PMP config bytes reject writes, bits 6:5 are WPRI
// zero, and reserved R=0/W=1 clears R/W/X (matching `PMP_ClearPermissions` in sail.json).
fn legalize_pmpcfg(old: u64, written: u64) -> u64 {
    let mut out = 0u64;
    for i in 0..8 {
        let shift = i * 8;
        let old_b = ((old >> shift) & 0xff) as u8;
        if (old_b & PMPCFG_L) != 0 {
            out |= (old_b as u64) << shift;
            continue;
        }
        let mut new_b = ((written >> shift) & 0xff) as u8 & PMPCFG_BYTE_MASK;
        if (new_b & (PMPCFG_R | PMPCFG_W)) == PMPCFG_W {
            new_b &= !(PMPCFG_R | PMPCFG_W | PMPCFG_X);
        }
        out |= (new_b as u64) << shift;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmpAccess {
    Fetch,
    Load,
    Store,
    /// Zicbom cache-block management ops succeed if either Load or Store is permitted.
    LoadOrStore,
}

#[derive(Clone, Copy, Default)]
struct PmpRegion {
    start: u128,
    end: u128,
    cfg: u8,
}

#[derive(Clone, Copy)]
pub struct CsrEntry {
    pub addr: u16,
    pub reset_value: u64,
    pub write_mask: u64,
    pub read_mask: u64,
    pub alias: Option<u16>,
    pub shift: Option<u32>,
    /// Legalizer sees (previous_value, raw_written) and returns the value to mask into place.
    /// Returning `previous_value` drops an illegal WARL write cleanly (e.g. unsupported satp.MODE).
    pub legalize: Option<fn(u64, u64) -> u64>,
}

impl CsrEntry {
    pub const fn new(addr: u16, reset_value: u64, write_mask: u64, read_mask: u64) -> Self {
        Self {
            addr,
            reset_value,
            write_mask,
            read_mask,
            alias: None,
            shift: None,
            legalize: None,
        }
    }

    pub const fn alias(mut self, target: u16) -> Self {
        self.alias = Some(target);
        self
    }

    pub const fn shift(mut self, bits: u32) -> Self {
        self.shift = Some(bits);
        self
    }

    pub const fn legalize(mut self, f: fn(u64, u64) -> u64) -> Self {
        self.legalize = Some(f);
        self
    }
}

#[derive(Clone, Default)]
struct HpmEvents {
    cycles: u32,
    instret: u32,
}

#[derive(Clone)]
pub struct Csrs {
    pub regs: [u64; CSR_REGS],
    /// Hardware-driven interrupt lines (CLINT MSIP/MTIP, PLIC MEIP/SEIP), OR'd
    /// into reads of `mip`/`sip` without latching into software-writable bits.
    pub hw_mip: u64,
    pub privilege: Privilege,
    /// Virtualization mode V (false = M/HS/U, true = VS/VU). Always false in M-mode.
    pub v: bool,
    /// Set when the retiring instruction wrote minstret directly so tick_counters
    /// leaves the written value intact rather than incrementing past it.
    pub instret_written: bool,
    // Skip unconfigured counters on the per-instruction path.
    active_hpm: u32,
    step_events: Option<HpmEvents>,
    // Pre-decoded PMP regions updated on pmpcfg/pmpaddr writes; active_mask skips OFF/empty entries.
    pmp_regions: [PmpRegion; PMP_COUNT as usize],
    pmp_active_mask: u64,
    table: BTreeMap<u16, CsrEntry>,
    /// Whether Sstc's comparison held for the core that this hart is checked against,
    /// which looks at the time a little before the instruction reads it.
    pub stimecmp_line: Option<bool>,
    /// Set when the hart stands in for a core without the full ISA.
    pub isa: Option<IsaSubset>,
}

impl Default for Csrs {
    fn default() -> Self {
        Self::new()
    }
}

impl Csrs {
    pub fn new() -> Self {
        let mut csrs = Self {
            regs: [0; CSR_REGS],
            hw_mip: 0,
            privilege: Privilege::Machine,
            v: false,
            instret_written: false,
            active_hpm: 0,
            step_events: None,
            pmp_regions: [PmpRegion::default(); PMP_COUNT as usize],
            pmp_active_mask: 0,
            table: BTreeMap::new(),
            stimecmp_line: None,
            isa: None,
        };

        // Unprivileged floating-point CSRs (fflags and frm are sub-fields of fcsr)
        csrs.implement(CsrEntry::new(FFLAGS, 0, FFLAGS_MASK, FFLAGS_MASK).alias(FCSR));
        csrs.implement(
            CsrEntry::new(FRM, 0, FRM_MASK, FRM_MASK)
                .alias(FCSR)
                .shift(FRM_SHIFT),
        );
        csrs.implement(CsrEntry::new(FCSR, 0, FCSR_MASK, FCSR_MASK));
        csrs.implement(CsrEntry::new(VSTART, 0, VSTART_MASK, VSTART_MASK));
        csrs.implement(CsrEntry::new(VXSAT, 0, 1, 1).alias(VCSR));
        csrs.implement(CsrEntry::new(VXRM, 0, 3, 3).alias(VCSR).shift(1));
        csrs.implement(CsrEntry::new(VCSR, 0, 7, 7));
        csrs.implement(CsrEntry::new(VL, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(VTYPE, VTYPE_VILL, 0, u64::MAX));
        csrs.implement(CsrEntry::new(VLENB, VLEN_BYTES as u64, 0, u64::MAX));

        // Unprivileged read-only counters (Zicntr + Zihpm)
        csrs.implement(CsrEntry::new(CYCLE, 0, 0, u64::MAX).alias(MCYCLE));
        csrs.implement(CsrEntry::new(TIME, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(INSTRET, 0, 0, u64::MAX).alias(MINSTRET));
        for i in 0..HPM_COUNT {
            csrs.implement(
                CsrEntry::new(HPMCOUNTER3 + i, 0, 0, u64::MAX).alias(MHPMCOUNTER3 + i),
            );
        }

        // Supervisor trap setup, handling & translation
        csrs.implement(
            CsrEntry::new(SSTATUS, 0, SSTATUS_WRITE_MASK, SSTATUS_READ_MASK).alias(MSTATUS),
        );
        csrs.implement(CsrEntry::new(SIE, 0, S_INT_MASK, S_INT_MASK).alias(MIE));
        csrs.implement(CsrEntry::new(STVEC, 0, u64::MAX, u64::MAX).legalize(legalize_tvec));
        csrs.implement(CsrEntry::new(SCOUNTOVF, 0, 0, 0xffff_fff8));
        csrs.implement(CsrEntry::new(SCOUNTEREN, 0, COUNTEREN_MASK, COUNTEREN_MASK));
        csrs.implement(
            CsrEntry::new(SENVCFG, 0, SENVCFG_WRITE_MASK, u64::MAX).legalize(legalize_senvcfg),
        );
        for addr in SSTATEEN0..=SSTATEEN3 {
            csrs.implement(CsrEntry::new(addr, 0, 0, 0));
        }
        csrs.implement(CsrEntry::new(SSCRATCH, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(SEPC, 0, !1, u64::MAX));
        csrs.implement(CsrEntry::new(SCAUSE, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(STVAL, 0, u64::MAX, u64::MAX));
        // Only SSIP and LCOFIP are writable through sip; STIP and SEIP are read-only in S-mode.
        csrs.implement(CsrEntry::new(SIP, 0, SIP_WRITE_MASK, S_INT_MASK).alias(MIP));
        // Reset stimecmp to u64::MAX so enabling menvcfg.STCE never fires a spurious STIP.
        csrs.implement(CsrEntry::new(STIMECMP, u64::MAX, u64::MAX, u64::MAX));
        csrs.implement(
            CsrEntry::new(SATP, 0, SATP_WRITE_MASK, u64::MAX).legalize(legalize_satp),
        );

        // Hypervisor trap setup, handling, configuration & G-stage translation
        csrs.implement(
            CsrEntry::new(HSTATUS, HSTATUS_RESET, HSTATUS_WRITE_MASK, HSTATUS_READ_MASK)
                .legalize(legalize_hstatus),
        );
        csrs.implement(CsrEntry::new(HEDELEG, 0, HEDELEG_MASK, HEDELEG_MASK));
        csrs.implement(CsrEntry::new(HIDELEG, 0, VS_INT_MASK, VS_INT_MASK));
        csrs.implement(CsrEntry::new(HIE, 0, VS_INT_MASK, VS_INT_MASK).alias(MIE));
        csrs.implement(CsrEntry::new(HTIMEDELTA, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(HCOUNTEREN, 0, COUNTEREN_MASK, COUNTEREN_MASK));
        // GEILEN = 0: hgeie and hgeip exist as read-only zero CSRs.
        csrs.implement(CsrEntry::new(HGEIE, 0, 0, 0));
        csrs.implement(
            CsrEntry::new(HENVCFG, 0, HENVCFG_WRITE_MASK, u64::MAX).legalize(legalize_senvcfg),
        );
        csrs.implement(CsrEntry::new(
            HSTATEEN0,
            0,
            HSTATEEN0_WRITE_MASK,
            HSTATEEN0_WRITE_MASK,
        ));
        for addr in HSTATEEN1..=HSTATEEN3 {
            csrs.implement(CsrEntry::new(addr, 0, STATEEN_SE0, STATEEN_SE0));
        }
        csrs.implement(CsrEntry::new(HTVAL, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(HIP, 0, HIP_WRITE_MASK, VS_INT_MASK).alias(MIP));
        csrs.implement(CsrEntry::new(HVIP, 0, VS_INT_MASK, VS_INT_MASK));
        csrs.implement(CsrEntry::new(HTINST, 0, u64::MAX, u64::MAX));
        csrs.implement(
            CsrEntry::new(HGATP, 0, HGATP_WRITE_MASK, HGATP_WRITE_MASK).legalize(legalize_hgatp),
        );
        csrs.implement(CsrEntry::new(HGEIP, 0, 0, 0));

        // Virtual supervisor trap setup, handling & VS-stage translation
        csrs.implement(CsrEntry::new(
            VSSTATUS,
            VSSTATUS_RESET,
            SSTATUS_WRITE_MASK,
            SSTATUS_READ_MASK,
        ));
        csrs.implement(CsrEntry::new(VSIE, 0, S_INT_MASK, S_INT_MASK).alias(MIE));
        csrs.implement(CsrEntry::new(VSTVEC, 0, u64::MAX, u64::MAX).legalize(legalize_tvec));
        csrs.implement(CsrEntry::new(VSSCRATCH, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(VSEPC, 0, !1, u64::MAX));
        csrs.implement(CsrEntry::new(VSCAUSE, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(VSTVAL, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(VSIP, 0, MIP_SSIP, S_INT_MASK).alias(MIP));
        // Reset vstimecmp to u64::MAX so enabling henvcfg.STCE never fires a spurious VSTIP.
        csrs.implement(CsrEntry::new(VSTIMECMP, u64::MAX, u64::MAX, u64::MAX));
        csrs.implement(
            CsrEntry::new(VSATP, 0, SATP_WRITE_MASK, u64::MAX).legalize(legalize_satp),
        );

        // Machine information, trap setup & handling
        csrs.implement(CsrEntry::new(MVENDORID, 0, 0, u64::MAX));
        // Matches ARCH_ID_VALUE / platform.archid in config/riscvalhalla-rv64gc/.
        csrs.implement(CsrEntry::new(MARCHID, 1, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MIMPID, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MHARTID, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MCONFIGPTR, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MISA, MISA_VAL, 0, u64::MAX));
        csrs.implement(
            CsrEntry::new(MSTATUS, MSTATUS_RESET, MSTATUS_WRITE_MASK, MSTATUS_READ_MASK)
                .legalize(legalize_mstatus),
        );
        csrs.implement(CsrEntry::new(MEDELEG, 0, MEDELEG_MASK, MEDELEG_MASK));
        csrs.implement(CsrEntry::new(
            MIDELEG,
            MIDELEG_RO_ONE,
            S_INT_MASK,
            MIDELEG_READ_MASK,
        ));
        csrs.implement(CsrEntry::new(MIE, 0, ALL_INT_MASK, ALL_INT_MASK));
        csrs.implement(CsrEntry::new(MTVEC, 0, u64::MAX, u64::MAX).legalize(legalize_tvec));
        csrs.implement(CsrEntry::new(MCOUNTEREN, 0, COUNTEREN_MASK, COUNTEREN_MASK));
        // FIOM, Zicbom (CBIE, CBCFE), Zicboz (CBZE), Svadu (ADUE), Svpbmt (PBMTE), and Sstc (STCE).
        csrs.implement(
            CsrEntry::new(MENVCFG, 0, MENVCFG_WRITE_MASK, u64::MAX).legalize(legalize_envcfg),
        );
        csrs.implement(CsrEntry::new(
            MSTATEEN0,
            0,
            MSTATEEN0_WRITE_MASK,
            MSTATEEN0_WRITE_MASK,
        ));
        // Bit 63 controls access to the matching hstateen and sstateen CSRs, and
        // with H it may not be read-only zero.
        for addr in MSTATEEN1..=MSTATEEN3 {
            csrs.implement(CsrEntry::new(addr, 0, STATEEN_SE0, STATEEN_SE0));
        }
        // Physical Memory Protection (64 entries, G=0, TOR/NA4/NAPOT).
        for i in (0..16u16).step_by(2) {
            csrs.implement(
                CsrEntry::new(PMPCFG0 + i, 0, u64::MAX, u64::MAX).legalize(legalize_pmpcfg),
            );
        }
        for i in 0..PMP_COUNT {
            csrs.implement(CsrEntry::new(PMPADDR0 + i, 0, PMPADDR_MASK, PMPADDR_MASK));
        }
        csrs.implement(CsrEntry::new(MSCRATCH, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MEPC, 0, !1, u64::MAX));
        csrs.implement(CsrEntry::new(MCAUSE, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MTVAL, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MIP, 0, MIP_WRITE_MASK, ALL_INT_MASK));
        csrs.implement(CsrEntry::new(MTINST, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MTVAL2, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MCYCLE, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MINSTRET, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(
            MCOUNTINHIBIT,
            0,
            MCOUNTINHIBIT_MASK,
            MCOUNTINHIBIT_MASK,
        ));
        for i in 0..HPM_COUNT {
            csrs.implement(CsrEntry::new(MHPMCOUNTER3 + i, 0, u64::MAX, u64::MAX));
            csrs.implement(
                CsrEntry::new(MHPMEVENT3 + i, 0, u64::MAX, u64::MAX).legalize(legalize_mhpmevent),
            );
        }
        csrs.implement(CsrEntry::new(TSELECT, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(TDATA1, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(TDATA2, 0, u64::MAX, u64::MAX));

        csrs.reset();
        csrs
    }

    pub fn implement(&mut self, entry: CsrEntry) {
        self.table.insert(entry.addr, entry);
    }

    /// Leaves only the CSRs and fields of `isa`, and resets them all.
    pub fn narrow(&mut self, isa: IsaSubset) {
        // cycle, time and instret, and with Sscofpmf two hpmcounters. The others are zero,
        // and without it not even that.
        let counters: u64 = if isa.b { 0b11111 } else { 0b111 };
        let mut mstatus = MSTATUS_MIE | MSTATUS_MPIE | MSTATUS_MPP_MASK | MSTATUS_MPRV | MSTATUS_TW;
        let mut mstatus_fixed = MSTATUS_UXL_MASK;
        let mut interrupts = MIP_MSIP | MIP_MTIP | MIP_MEIP;
        let mut s_interrupts = MIP_SSIP | MIP_STIP | MIP_SEIP;
        if isa.b {
            s_interrupts |= MIP_LCOFIP;
        }
        let mut sstatus = MSTATUS_SIE | MSTATUS_SPIE | MSTATUS_SPP | MSTATUS_SUM | MSTATUS_MXR;
        if isa.f {
            mstatus |= MSTATUS_FS_MASK;
            mstatus_fixed |= MSTATUS_SD;
            sstatus |= MSTATUS_FS_MASK;
        }
        if isa.s {
            mstatus |= sstatus | MSTATUS_TVM | MSTATUS_TSR;
            mstatus_fixed |= MSTATUS_SXL_MASK;
            interrupts |= s_interrupts;
        }

        self.isa = Some(isa);
        self.table.retain(|&addr, entry| {
            let (write, read) = match addr {
                MSTATUS => (mstatus, mstatus | mstatus_fixed),
                MIE => (interrupts, interrupts),
                MIP if isa.s => (s_interrupts, interrupts),
                MIP => (0, interrupts),
                MHPMCOUNTER3 | MHPMCOUNTER4 if isa.b => (u64::MAX, u64::MAX),
                MHPMEVENT3 | MHPMEVENT4 if isa.b => {
                    let mask = MHPMEVENT_OF
                        | MHPMEVENT_MINH
                        | MHPMEVENT_SINH
                        | MHPMEVENT_UINH
                        | MHPMEVENT_SELECTOR;
                    (mask, u64::MAX)
                }
                HPMCOUNTER3..=HPMCOUNTER31 if isa.b => (entry.write_mask, entry.read_mask),
                MCOUNTEREN => (counters, counters),
                MCOUNTINHIBIT => (counters & !2, counters & !2),
                MENVCFG if isa.b => {
                    let mask = ENVCFG_WRITE_MASK | MENVCFG_PBMTE | MENVCFG_STCE;
                    (mask, u64::MAX)
                }
                MENVCFG => (MENVCFG_FIOM, u64::MAX),
                MEPC if isa.c => (!1, u64::MAX),
                MEPC => (!3, u64::MAX),
                MHPMCOUNTER3..=MHPMCOUNTER31 | MHPMEVENT3..=MHPMEVENT31 => (0, 0),
                CYCLE | TIME | INSTRET | MVENDORID | MARCHID | MIMPID | MHARTID | MCONFIGPTR
                | MISA | MTVEC | MSCRATCH | MCAUSE | MTVAL | MCYCLE | MINSTRET => {
                    (entry.write_mask, entry.read_mask)
                }
                FFLAGS | FRM | FCSR if isa.f => (entry.write_mask, entry.read_mask),
                _ if !isa.s => return false,
                SSTATUS => (sstatus, sstatus | mstatus_fixed & !MSTATUS_SXL_MASK),
                SIE => (s_interrupts, s_interrupts),
                SIP => (s_interrupts & SIP_WRITE_MASK, s_interrupts),
                SCOUNTOVF if isa.b => (entry.write_mask, entry.read_mask),
                SCOUNTEREN => (counters, counters),
                SENVCFG if !isa.b => (MENVCFG_FIOM, u64::MAX),
                STIMECMP if !isa.b => return false,
                MIDELEG => (s_interrupts, s_interrupts),
                // Without H, ecall from VS-mode and the guest-page faults are gone.
                MEDELEG => (0xb3ff, 0xb3ff),
                STVEC | SSCRATCH | SEPC | SCAUSE | STVAL | SATP | SENVCFG | STIMECMP => {
                    (entry.write_mask, entry.read_mask)
                }
                _ => return false,
            };
            (entry.write_mask, entry.read_mask) = (write, read);
            match addr {
                MISA => entry.reset_value = isa.misa(),
                MIDELEG => entry.reset_value = 0,
                MSTATUS => entry.reset_value &= mstatus_fixed,
                _ => {}
            }
            true
        });
        if !isa.s {
            // MPP can then hold only U and M.
            self.table.get_mut(&MSTATUS).unwrap().legalize = Some(|old, written| {
                if matches!(written & MSTATUS_MPP_MASK, 0 | MSTATUS_MPP_MASK) {
                    written
                } else {
                    (written & !MSTATUS_MPP_MASK) | (old & MSTATUS_MPP_MASK)
                }
            });
        }
        self.reset();
    }

    #[inline]
    fn pmp_cfg_byte(&self, idx: usize) -> u8 {
        let csr = PMPCFG0 as usize + (idx / 8) * 2;
        ((self.regs[csr] >> ((idx % 8) * 8)) & 0xff) as u8
    }

    fn pmp_addr_locked(&self, idx: usize) -> bool {
        if (self.pmp_cfg_byte(idx) & PMPCFG_L) != 0 {
            return true;
        }
        if idx + 1 < PMP_COUNT as usize {
            let next = self.pmp_cfg_byte(idx + 1);
            if (next & PMPCFG_L) != 0 && (next & PMPCFG_A_MASK) == PMPCFG_A_TOR {
                return true;
            }
        }
        false
    }

    fn update_pmp_entry(&mut self, idx: usize) {
        let cfg = self.pmp_cfg_byte(idx);
        let raw_addr = self.regs[PMPADDR0 as usize + idx] & PMPADDR_MASK;
        let (start, end) = match cfg & PMPCFG_A_MASK {
            PMPCFG_A_OFF => (0u128, 0u128),
            PMPCFG_A_TOR => {
                let lo = if idx == 0 {
                    0u128
                } else {
                    ((self.regs[PMPADDR0 as usize + idx - 1] & PMPADDR_MASK) as u128) << 2
                };
                let hi = (raw_addr as u128) << 2;
                if lo < hi { (lo, hi) } else { (0, 0) }
            }
            PMPCFG_A_NA4 => {
                let base = (raw_addr as u128) << 2;
                (base, base + 4)
            }
            PMPCFG_A_NAPOT => {
                // Trailing ones count k in 0..=54; region size is 2^(k + 3) bytes.
                let k = (!raw_addr).trailing_zeros();
                let mask = !((1u128 << (k + 1)) - 1);
                let base = ((raw_addr as u128) & mask) << 2;
                (base, base + (1u128 << (k + 3)))
            }
            _ => unreachable!(),
        };
        self.pmp_regions[idx] = PmpRegion { start, end, cfg };
        if start < end {
            self.pmp_active_mask |= 1u64 << idx;
        } else {
            self.pmp_active_mask &= !(1u64 << idx);
        }
    }

    #[inline]
    pub fn pmp_check(
        &self,
        paddr: u64,
        len: u64,
        access: PmpAccess,
        privilege: Privilege,
    ) -> bool {
        let mut mask = self.pmp_active_mask;
        if mask == 0 {
            // A hart without PMP allows everything.
            return privilege == Privilege::Machine || self.isa.is_some();
        }
        let start = paddr as u128;
        let stop = start + len as u128;
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let e = self.pmp_regions[i];
            if e.start < stop && start < e.end {
                // Per Priv Spec 3.7.1, the lowest-numbered entry matching any byte
                // determines the outcome, and a partial match always fails regardless
                // of L/R/W/X.
                if e.start > start || stop > e.end {
                    return false;
                }
                if privilege == Privilege::Machine && (e.cfg & PMPCFG_L) == 0 {
                    return true;
                }
                return match access {
                    PmpAccess::Fetch => (e.cfg & PMPCFG_X) != 0,
                    PmpAccess::Load => (e.cfg & PMPCFG_R) != 0,
                    PmpAccess::Store => (e.cfg & PMPCFG_W) != 0,
                    PmpAccess::LoadOrStore => (e.cfg & (PMPCFG_R | PMPCFG_W)) != 0,
                };
            }
        }
        privilege == Privilege::Machine
    }

    /// `hstateen<n>`, whose bits are zero wherever those of `mstateen<n>` are.
    pub fn effective_hstateen(&self, n: u16) -> u64 {
        self.regs[(HSTATEEN0 + n) as usize] & self.regs[(MSTATEEN0 + n) as usize]
    }

    pub fn sstc_active(&self) -> bool {
        (self.regs[MENVCFG as usize] & MENVCFG_STCE) != 0
    }

    pub fn effective_henvcfg(&self) -> u64 {
        let mask = (self.regs[MENVCFG as usize] & HENVCFG_MENVCFG_DEP) | !HENVCFG_MENVCFG_DEP;
        self.regs[HENVCFG as usize] & mask
    }

    pub fn vs_sstc_active(&self) -> bool {
        (self.effective_henvcfg() & MENVCFG_STCE) != 0
    }

    pub fn effective_mideleg(&self) -> u64 {
        (self.regs[MIDELEG as usize] & S_INT_MASK) | self.mideleg_ro_one()
    }

    fn mideleg_ro_one(&self) -> u64 {
        if self.isa.is_some() { 0 } else { MIDELEG_RO_ONE }
    }

    pub fn reset(&mut self) {
        self.regs.fill(0);
        self.hw_mip = 0;
        self.privilege = Privilege::Machine;
        self.v = false;
        self.instret_written = false;
        self.active_hpm = 0;
        self.step_events = None;
        self.pmp_regions.fill(PmpRegion::default());
        self.pmp_active_mask = 0;
        for entry in self.table.values() {
            if entry.alias.is_none() {
                self.regs[entry.addr as usize] = entry.reset_value;
            }
        }
    }

    pub fn set_hw_mip(&mut self, bits: u64) {
        self.hw_mip = bits & HW_MIP_MASK;
    }

    fn effective_mip_raw(&self) -> u64 {
        let mut raw = self.regs[MIP as usize]
            | (self.regs[HVIP as usize] & (MIP_VSTIP | MIP_VSEIP))
            | self.hw_mip;
        // Per Sstc spec, when menvcfg.STCE=1, mip.STIP is driven exclusively by
        // the `time >= stimecmp` comparator rather than software writes to mip.
        if self.sstc_active() {
            raw &= !MIP_STIP;
            let reached = self.regs[TIME as usize] >= self.regs[STIMECMP as usize];
            if self.stimecmp_line.unwrap_or(reached) {
                raw |= MIP_STIP;
            }
        }
        // Per Sstc + H spec, when menvcfg.STCE=1 and henvcfg.STCE=1, VSTIP in
        // mip/hip/vsip is the OR of hvip.VSTIP and `(time + htimedelta) >= vstimecmp`.
        if self.vs_sstc_active() {
            let vtime = self.regs[TIME as usize].wrapping_add(self.regs[HTIMEDELTA as usize]);
            if vtime >= self.regs[VSTIMECMP as usize] {
                raw |= MIP_VSTIP;
            }
        }
        raw
    }

    pub fn effective_mip(&self) -> u64 {
        self.effective_mip_raw() & ALL_INT_MASK
    }

    pub fn fp_enabled(&self) -> bool {
        (self.regs[MSTATUS as usize] & MSTATUS_FS_MASK) != MSTATUS_FS_OFF
            && (!self.v || (self.regs[VSSTATUS as usize] & MSTATUS_FS_MASK) != MSTATUS_FS_OFF)
    }

    pub fn mark_fp_dirty(&mut self) {
        self.regs[MSTATUS as usize] |= MSTATUS_FS_DIRTY;
        if self.v {
            self.regs[VSSTATUS as usize] |= MSTATUS_FS_DIRTY;
        }
    }

    fn is_fp_csr(addr: u16) -> bool {
        matches!(addr, FFLAGS | FRM | FCSR)
    }

    pub fn vector_enabled(&self) -> bool {
        self.regs[MSTATUS as usize] & MSTATUS_VS_MASK != MSTATUS_VS_OFF
            && (!self.v || self.regs[VSSTATUS as usize] & MSTATUS_VS_MASK != MSTATUS_VS_OFF)
    }

    pub fn mark_vector_dirty(&mut self) {
        self.regs[MSTATUS as usize] |= MSTATUS_VS_DIRTY;
        if self.v {
            self.regs[VSSTATUS as usize] |= MSTATUS_VS_DIRTY;
        }
    }

    fn is_vector_csr(addr: u16) -> bool {
        matches!(addr, VSTART | VXSAT | VXRM | VCSR | VL | VTYPE | VLENB)
    }

    /// Maps S-level CSR addresses to their VS counterparts when executing with V=1.
    fn effective_addr(&self, addr: u16) -> u16 {
        if self.v {
            match addr {
                SSTATUS => VSSTATUS,
                SIE => VSIE,
                STVEC => VSTVEC,
                SSCRATCH => VSSCRATCH,
                SEPC => VSEPC,
                SCAUSE => VSCAUSE,
                STVAL => VSTVAL,
                SIP => VSIP,
                STIMECMP => VSTIMECMP,
                SATP => VSATP,
                _ => addr,
            }
        } else {
            addr
        }
    }

    fn check_access(&self, addr: u16, is_write: bool) -> Result<(CsrEntry, u16), Trap> {
        // Unimplemented CSRs always raise IllegalInstr, never VirtualInstr.
        if !self.table.contains_key(&addr) {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        // CSRs with bits 11:10 == 0b11 are architecturally read-only; writing them
        // always raises IllegalInstr, even in VS/VU mode.
        if is_write && ((addr >> 10) & 0b11) == 0b11 {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        // Per Smstateen spec, mstateen0.ENVCFG gates access to xenvcfg, and bit 63 of
        // each mstateen access to the matching xstateen CSRs, from all privilege modes below M (always raising IllegalInstr,
        // even when V=1).
        if self.privilege < Privilege::Machine && self.isa.is_none() {
            if matches!(addr, SENVCFG | HENVCFG)
                && (self.regs[MSTATEEN0 as usize] & STATEEN_ENVCFG) == 0
            {
                return Err(Trap::exception(Exception::IllegalInstr, 0));
            }
            let stateen = match addr {
                SSTATEEN0..=SSTATEEN3 => Some(addr - SSTATEEN0),
                HSTATEEN0..=HSTATEEN3 => Some(addr - HSTATEEN0),
                _ => None,
            };
            if let Some(n) = stateen
                && (self.regs[(MSTATEEN0 + n) as usize] & STATEEN_SE0) == 0
            {
                return Err(Trap::exception(Exception::IllegalInstr, 0));
            }
        }
        // Per Sstc spec, below M-mode stimecmp/vstimecmp fail with IllegalInstr
        // whenever menvcfg.STCE=0 or mcounteren.TM=0 (not HS-qualified).
        if matches!(addr, STIMECMP | VSTIMECMP)
            && self.privilege < Privilege::Machine
            && ((self.regs[MENVCFG as usize] & MENVCFG_STCE) == 0
                || (self.regs[MCOUNTEREN as usize] & (1 << 1)) == 0)
        {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        let required_priv = ((addr >> 8) & 0b11) as u8;
        let effective_priv = if self.privilege == Privilege::Supervisor && !self.v {
            0b10
        } else {
            self.privilege as u8
        };
        if effective_priv < required_priv {
            // Per Priv Spec 21.6.1, accessing an S/HS/VS CSR (priv <= 0b10) with
            // insufficient privilege while V=1 raises VirtualInstr; M CSRs raise IllegalInstr.
            let cause = if self.v && required_priv <= 0b10 {
                Exception::VirtualInstr
            } else {
                Exception::IllegalInstr
            };
            return Err(Trap::exception(cause, 0));
        }
        // Accessing fflags/frm/fcsr traps with IllegalInstr whenever FS is Off
        // (in mstatus, or in vsstatus when V=1).
        if Self::is_fp_csr(addr) && !self.fp_enabled() {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        if Self::is_vector_csr(addr) && !self.vector_enabled() {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        // Unprivileged counters (0xc00..=0xc1f) check mcounteren (IllegalInstr),
        // then hcounteren when V=1 (VirtualInstr), then scounteren in U/VU mode.
        if (addr & !0x1f) == 0xc00 {
            let bit = 1u64 << (addr & 0x1f);
            if self.privilege < Privilege::Machine && (self.regs[MCOUNTEREN as usize] & bit) == 0 {
                return Err(Trap::exception(Exception::IllegalInstr, 0));
            }
            if self.v && (self.regs[HCOUNTEREN as usize] & bit) == 0 {
                return Err(Trap::exception(Exception::VirtualInstr, 0));
            }
            // Without S-mode there is no scounteren.
            if self.privilege < Privilege::Supervisor
                && self.isa.is_none_or(|isa| isa.s)
                && (self.regs[SCOUNTEREN as usize] & bit) == 0
            {
                let cause = if self.v {
                    Exception::VirtualInstr
                } else {
                    Exception::IllegalInstr
                };
                return Err(Trap::exception(cause, 0));
            }
        }
        // In VS-mode, the hstateen CSRs additionally gate senvcfg and sstateen0..3.
        if self.v {
            if addr == SENVCFG && (self.effective_hstateen(0) & STATEEN_ENVCFG) == 0 {
                return Err(Trap::exception(Exception::VirtualInstr, 0));
            }
            if matches!(addr, SSTATEEN0..=SSTATEEN3)
                && (self.effective_hstateen(addr - SSTATEEN0) & STATEEN_SE0) == 0
            {
                return Err(Trap::exception(Exception::VirtualInstr, 0));
            }
        }
        // In VS-mode, stimecmp (aliased to vstimecmp) additionally requires
        // henvcfg.STCE and hcounteren.TM.
        if addr == STIMECMP
            && self.v
            && ((self.effective_henvcfg() & MENVCFG_STCE) == 0
                || (self.regs[HCOUNTEREN as usize] & (1 << 1)) == 0)
        {
            return Err(Trap::exception(Exception::VirtualInstr, 0));
        }
        // mstatus.TVM traps satp and hgatp in HS-mode (no effect when V=1);
        // hstatus.VTVM traps satp (vsatp) in VS-mode with VirtualInstr.
        if !self.v
            && self.privilege == Privilege::Supervisor
            && matches!(addr, SATP | HGATP)
            && (self.regs[MSTATUS as usize] & MSTATUS_TVM) != 0
        {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        if self.v && addr == SATP && (self.regs[HSTATUS as usize] & HSTATUS_VTVM) != 0 {
            return Err(Trap::exception(Exception::VirtualInstr, 0));
        }
        let eff_addr = self.effective_addr(addr);
        let entry = self
            .table
            .get(&eff_addr)
            .copied()
            .ok_or_else(|| Trap::exception(Exception::IllegalInstr, 0))?;
        Ok((entry, eff_addr))
    }

    pub fn read(&self, addr: u16) -> Result<u64, Trap> {
        let (entry, eff_addr) = self.check_access(addr, false)?;
        Ok(self.value(&entry, eff_addr))
    }

    /// The value an M-mode read returns, whatever the current mode, or `None`
    /// for an unimplemented CSR.
    pub fn peek(&self, addr: u16) -> Option<u64> {
        let entry = self.table.get(&addr)?;
        Some(match addr {
            TIME => self.regs[TIME as usize],
            SCOUNTOVF => self.overflow_bits(),
            _ => self.value(entry, addr),
        })
    }

    /// Every implemented CSR, in address order.
    pub fn addresses(&self) -> impl Iterator<Item = u16> + '_ {
        self.table.keys().copied()
    }

    /// Whether `addr` is a view of another CSR rather than state of its own.
    pub fn is_alias(&self, addr: u16) -> bool {
        self.table.get(&addr).is_some_and(|e| e.alias.is_some())
    }

    fn overflow_bits(&self) -> u64 {
        (0..HPM_COUNT)
            .filter(|i| self.regs[(MHPMEVENT3 + i) as usize] & MHPMEVENT_OF != 0)
            .fold(0, |bits, i| bits | 1 << (i + 3))
    }

    fn value(&self, entry: &CsrEntry, eff_addr: u16) -> u64 {
        match eff_addr {
            TIME => {
                if self.v {
                    self.regs[TIME as usize].wrapping_add(self.regs[HTIMEDELTA as usize])
                } else {
                    self.regs[TIME as usize]
                }
            }
            HENVCFG => self.effective_henvcfg(),
            HSTATEEN0..=HSTATEEN3 => self.effective_hstateen(eff_addr - HSTATEEN0),
            MIDELEG => self.effective_mideleg(),
            MIP => self.effective_mip_raw() & ALL_INT_MASK,
            SIP => self.effective_mip_raw() & S_INT_MASK & self.effective_mideleg(),
            HIP => self.effective_mip_raw() & VS_INT_MASK,
            HVIP => {
                (self.regs[HVIP as usize] & (MIP_VSTIP | MIP_VSEIP))
                    | (self.regs[MIP as usize] & MIP_VSSIP)
            }
            VSIP => (self.effective_mip_raw() & self.regs[HIDELEG as usize] & VS_INT_MASK) >> 1,
            SIE => self.regs[MIE as usize] & S_INT_MASK & self.effective_mideleg(),
            HIE => self.regs[MIE as usize] & VS_INT_MASK,
            VSIE => (self.regs[MIE as usize] & self.regs[HIDELEG as usize] & VS_INT_MASK) >> 1,
            SCOUNTOVF => {
                // M-mode sees every OF bit. HS-mode masks by mcounteren; VS-mode
                // masks by both mcounteren and hcounteren.
                let mut overflow = self.overflow_bits();
                if self.privilege < Privilege::Machine {
                    overflow &= self.regs[MCOUNTEREN as usize];
                }
                if self.v {
                    overflow &= self.regs[HCOUNTEREN as usize];
                }
                overflow
            }
            _ => {
                let backing = entry.alias.unwrap_or(entry.addr) as usize;
                let raw = self.regs[backing];
                let shifted = match entry.shift {
                    Some(s) => raw >> s,
                    None => raw,
                };
                let mut value = shifted & entry.read_mask;
                // SD summarizes all extension contexts in mstatus, sstatus, and vsstatus.
                if (backing == MSTATUS as usize || backing == VSSTATUS as usize)
                    && (raw & MSTATUS_FS_MASK == MSTATUS_FS_DIRTY
                        || raw & MSTATUS_VS_MASK == MSTATUS_VS_DIRTY)
                {
                    value |= MSTATUS_SD & entry.read_mask;
                }
                value
            }
        }
    }

    pub fn write(&mut self, addr: u16, mut value: u64) -> Result<(), Trap> {
        let (entry, eff_addr) = self.check_access(addr, true)?;
        match eff_addr {
            HVIP => {
                self.regs[MIP as usize] =
                    (self.regs[MIP as usize] & !MIP_VSSIP) | (value & MIP_VSSIP);
                self.regs[HVIP as usize] = value & (MIP_VSTIP | MIP_VSEIP);
                return Ok(());
            }
            VSIP => {
                if (self.regs[HIDELEG as usize] & MIP_VSSIP) != 0 {
                    self.regs[MIP as usize] =
                        (self.regs[MIP as usize] & !MIP_VSSIP) | ((value << 1) & MIP_VSSIP);
                }
                return Ok(());
            }
            VSIE => {
                let mask = self.regs[HIDELEG as usize] & VS_INT_MASK;
                self.regs[MIE as usize] =
                    ((value << 1) & mask) | (self.regs[MIE as usize] & !mask);
                return Ok(());
            }
            _ => {}
        }

        // Locked PMP address registers (and the preceding pmpaddr of a locked TOR entry)
        // silently ignore writes per Priv Spec 3.7.1.
        if matches!(eff_addr, PMPADDR0..=PMPADDR63)
            && self.pmp_addr_locked((eff_addr - PMPADDR0) as usize)
        {
            return Ok(());
        }

        let backing = entry.alias.unwrap_or(entry.addr) as usize;
        let old = self.regs[backing];
        // A legalizer sees the raw written value and the register it replaces so
        // an illegal WARL write can return `old` unchanged; write_mask still applies.
        if let Some(legalize) = entry.legalize {
            let old_for_legalize = if eff_addr == HENVCFG {
                self.effective_henvcfg()
            } else {
                old
            };
            value = legalize(old_for_legalize, value);
        }
        let shift = entry.shift.unwrap_or(0);
        let mut write_mask = entry.write_mask;
        // Interrupts not delegated in mideleg are read-only zero in HS sie and sip.
        if matches!(eff_addr, SIE | SIP) {
            write_mask &= self.effective_mideleg();
        }
        // Per Sstc spec, mip.STIP is read-only when menvcfg.STCE=1.
        if backing == MIP as usize && self.sstc_active() {
            write_mask &= !MIP_STIP;
        }
        // henvcfg.{ADUE, PBMTE, STCE} are read-only 0 whenever their menvcfg bit is 0.
        if eff_addr == HENVCFG {
            let dep_mask =
                (self.regs[MENVCFG as usize] & HENVCFG_MENVCFG_DEP) | !HENVCFG_MENVCFG_DEP;
            write_mask &= dep_mask;
        }
        if let HSTATEEN0..=HSTATEEN3 = eff_addr {
            write_mask &= self.regs[(eff_addr - HSTATEEN0 + MSTATEEN0) as usize];
        }
        let mask = write_mask << shift;
        self.regs[backing] = ((value << shift) & mask) | (old & !mask);
        if eff_addr == MIDELEG {
            self.regs[MIDELEG as usize] |= self.mideleg_ro_one();
        }
        if let MSTATEEN0..=MSTATEEN3 = eff_addr {
            let n = eff_addr - MSTATEEN0;
            self.regs[(HSTATEEN0 + n) as usize] &= self.regs[eff_addr as usize];
        }
        match eff_addr {
            PMPCFG0..=PMPCFG14 if (eff_addr - PMPCFG0).is_multiple_of(2) => {
                let base = ((eff_addr - PMPCFG0) as usize / 2) * 8;
                for i in base..base + 8 {
                    self.update_pmp_entry(i);
                }
            }
            PMPADDR0..=PMPADDR63 => {
                let idx = (eff_addr - PMPADDR0) as usize;
                self.update_pmp_entry(idx);
                if idx + 1 < PMP_COUNT as usize {
                    self.update_pmp_entry(idx + 1);
                }
            }
            _ => {}
        }
        if Self::is_fp_csr(eff_addr) {
            self.mark_fp_dirty();
        }
        if Self::is_vector_csr(eff_addr) {
            self.mark_vector_dirty();
        }
        match eff_addr {
            MINSTRET => self.instret_written = true,
            MHPMEVENT3..=MHPMEVENT31 => {
                let bit = 1 << (eff_addr - MHPMEVENT3 + 3);
                if value & MHPMEVENT_SELECTOR != 0 {
                    self.active_hpm |= bit;
                } else {
                    self.active_hpm &= !bit;
                }
            }
            MHPMCOUNTER3..=MHPMCOUNTER31 => {
                // An explicit CSR write wins over the same instruction's increment.
                if let Some(events) = &mut self.step_events {
                    let bit = 1 << (eff_addr - MHPMCOUNTER3 + 3);
                    events.cycles &= !bit;
                    events.instret &= !bit;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn bitset(&mut self, addr: u16, mask: u64) -> Result<u64, Trap> {
        let old = self.read(addr)?;
        // Per Priv Spec 3.1.9, CSRRS/CSRRC on mip/sip/hip/vsip return the OR of
        // software-writable bits and hardware/hvip/Sstc signals, but the writeback
        // only modifies the software-writable bits.
        let eff_addr = self.effective_addr(addr);
        let base = match eff_addr {
            MIP | SIP | HIP => self.regs[MIP as usize],
            VSIP => (self.regs[MIP as usize] & MIP_VSSIP) >> 1,
            _ => old,
        };
        self.write(addr, base | mask)?;
        Ok(old)
    }

    pub fn bitclear(&mut self, addr: u16, mask: u64) -> Result<u64, Trap> {
        let old = self.read(addr)?;
        let eff_addr = self.effective_addr(addr);
        let base = match eff_addr {
            MIP | SIP | HIP => self.regs[MIP as usize],
            VSIP => (self.regs[MIP as usize] & MIP_VSSIP) >> 1,
            _ => old,
        };
        self.write(addr, base & !mask)?;
        Ok(old)
    }

    pub(crate) fn begin_step(&mut self) {
        // Trap entry and xRET change privilege before retirement. Select
        // events using the mode and configuration that began this step.
        self.step_events = Some(self.hpm_events());
    }

    fn hpm_events(&self) -> HpmEvents {
        let inhibit = match (self.privilege, self.v) {
            (Privilege::Machine, _) => MHPMEVENT_MINH,
            (Privilege::Supervisor, false) => MHPMEVENT_SINH,
            (Privilege::User, false) => MHPMEVENT_UINH,
            (Privilege::Supervisor, true) => MHPMEVENT_VSINH,
            (Privilege::User, true) => MHPMEVENT_VUINH,
        };
        let mut events = HpmEvents::default();
        let mut active = self.active_hpm & !(self.regs[MCOUNTINHIBIT as usize] as u32);
        while active != 0 {
            let n = active.trailing_zeros();
            active &= active - 1;
            let event = self.regs[MHPMEVENT3 as usize + n as usize - 3];
            if event & inhibit == 0 {
                match event & MHPMEVENT_SELECTOR {
                    HPM_CYCLES => events.cycles |= 1 << n,
                    HPM_INSTRET => events.instret |= 1 << n,
                    _ => {}
                }
            }
        }
        events
    }

    fn tick_hpm(&mut self, retired: bool) {
        let events = self.step_events.take().unwrap_or_else(|| self.hpm_events());
        let mut pending = events.cycles;
        if retired {
            pending |= events.instret;
        }
        while pending != 0 {
            let i = pending.trailing_zeros() as usize - 3;
            pending &= pending - 1;
            let counter = &mut self.regs[MHPMCOUNTER3 as usize + i];
            *counter = counter.wrapping_add(1);
            if *counter != 0 {
                continue;
            }
            let event = &mut self.regs[MHPMEVENT3 as usize + i];
            // OF suppresses further requests, but counting continues.
            // Software acknowledges LCOFIP independently of rearming OF.
            if *event & MHPMEVENT_OF == 0 {
                *event |= MHPMEVENT_OF;
                self.regs[MIP as usize] |= MIP_LCOFIP;
            }
        }
    }

    pub fn tick_counters(&mut self, instruction_retired: bool, tick_time: bool) {
        let inhibit = self.regs[MCOUNTINHIBIT as usize];
        if inhibit & 1 == 0 {
            self.regs[MCYCLE as usize] = self.regs[MCYCLE as usize].wrapping_add(1);
        }
        if instruction_retired && !self.instret_written && (inhibit & (1 << 2)) == 0 {
            self.regs[MINSTRET as usize] = self.regs[MINSTRET as usize].wrapping_add(1);
        }
        self.instret_written = false;
        self.tick_hpm(instruction_retired);
        // time tracks a real-time clock rather than retired-instruction counters,
        // so mcountinhibit never stops it.
        if tick_time {
            self.regs[TIME as usize] = self.regs[TIME as usize].wrapping_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn misa_advertises_s_and_u_and_is_read_only() {
        let mut csrs = Csrs::new();
        let misa = csrs.read(MISA).unwrap();
        assert_ne!(misa & MISA_A, 0);
        assert_ne!(misa & MISA_B, 0);
        assert_ne!(misa & MISA_C, 0);
        assert_ne!(misa & MISA_D, 0);
        assert_ne!(misa & MISA_F, 0);
        assert_ne!(misa & MISA_H, 0);
        assert_ne!(misa & MISA_S, 0);
        assert_ne!(misa & MISA_U, 0);
        csrs.write(MISA, 0).unwrap();
        assert_eq!(csrs.read(MISA).unwrap(), misa);
    }

    #[test]
    fn mstatus_and_sstatus_aliasing_and_warl_fields() {
        let mut csrs = Csrs::new();
        assert_eq!(csrs.read(MSTATUS).unwrap(), MSTATUS_RESET);
        assert_eq!(csrs.read(SSTATUS).unwrap(), 2 << MSTATUS_UXL_SHIFT);

        // Reserved MPP=0b10 retains prior MPP while applying other writable bits.
        csrs.write(MSTATUS, MSTATUS_MIE | (3 << MSTATUS_MPP_SHIFT))
            .unwrap();
        csrs.write(
            MSTATUS,
            MSTATUS_SIE | (0b10 << MSTATUS_MPP_SHIFT) | MSTATUS_MPRV,
        )
        .unwrap();
        let mstatus = csrs.read(MSTATUS).unwrap();
        assert_eq!(
            (mstatus & MSTATUS_MPP_MASK) >> MSTATUS_MPP_SHIFT,
            Privilege::Machine as u64
        );
        assert_ne!(mstatus & MSTATUS_SIE, 0);
        assert_ne!(mstatus & MSTATUS_MPRV, 0);
        assert_eq!(mstatus & MSTATUS_MIE, 0);
        // SXL and UXL remain read-only 2.
        assert_eq!(mstatus & (MSTATUS_SXL_MASK | MSTATUS_UXL_MASK), MSTATUS_RESET);

        // Writing through sstatus cannot modify M-only bits (e.g. MIE, MPP, MPRV),
        // and setting FS=Dirty sets the read-only SD summary bit.
        csrs.privilege = Privilege::Supervisor;
        csrs.write(SSTATUS, u64::MAX).unwrap();
        assert_eq!(
            csrs.read(SSTATUS).unwrap(),
            SSTATUS_WRITE_MASK | (2 << MSTATUS_UXL_SHIFT) | MSTATUS_SD
        );
        csrs.privilege = Privilege::Machine;
        assert_eq!(csrs.read(MSTATUS).unwrap() & MSTATUS_MIE, 0);
        assert_ne!(csrs.read(MSTATUS).unwrap() & MSTATUS_MPRV, 0);
        assert_eq!(
            (csrs.read(MSTATUS).unwrap() & MSTATUS_MPP_MASK) >> MSTATUS_MPP_SHIFT,
            Privilege::Machine as u64
        );
    }

    #[test]
    fn delegation_and_interrupt_masks() {
        let mut csrs = Csrs::new();
        csrs.write(MEDELEG, u64::MAX).unwrap();
        assert_eq!(csrs.read(MEDELEG).unwrap() & (1 << 11), 0);
        assert_eq!(csrs.read(MEDELEG).unwrap(), MEDELEG_MASK);

        // Undelegated interrupts are read-only zero in sie and sip.
        csrs.write(MIE, ALL_INT_MASK).unwrap();
        assert_eq!(csrs.read(SIE).unwrap(), 0);
        csrs.write(SIE, 0).unwrap();
        assert_eq!(csrs.read(MIE).unwrap(), ALL_INT_MASK);
        csrs.write(SIP, S_INT_MASK).unwrap();
        assert_eq!(csrs.read(MIP).unwrap(), 0);
        assert_eq!(csrs.read(SIP).unwrap(), 0);

        csrs.write(MIDELEG, u64::MAX).unwrap();
        assert_eq!(csrs.read(MIDELEG).unwrap(), S_INT_MASK | MIDELEG_RO_ONE);

        csrs.write(MIE, u64::MAX).unwrap();
        assert_eq!(csrs.read(MIE).unwrap(), ALL_INT_MASK);
        assert_eq!(csrs.read(SIE).unwrap(), S_INT_MASK);

        // Only SSIP, LCOFIP, and VSSIP are writable through mip (SSIP and LCOFIP through sip).
        csrs.write(MIP, ALL_INT_MASK).unwrap();
        assert_eq!(csrs.read(MIP).unwrap(), S_INT_MASK | MIP_VSSIP);
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(csrs.read(SIP).unwrap(), S_INT_MASK);
        csrs.write(SIP, 0).unwrap();
        assert_eq!(csrs.read(SIP).unwrap(), S_INT_MASK & !SIP_WRITE_MASK);

        // menvcfg exposes FIOM, CBIE, CBCFE, CBZE, and STCE and ignores unimplemented fields.
        csrs.privilege = Privilege::Machine;
        csrs.write(MENVCFG, u64::MAX).unwrap();
        assert_eq!(csrs.read(MENVCFG).unwrap(), MENVCFG_WRITE_MASK);
    }

    #[test]
    fn satp_legalizes_mode_and_tvm_traps_in_s_mode() {
        let mut csrs = Csrs::new();
        let sv39 = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (0x1234 << SATP_ASID_SHIFT) | 0x8_0000;
        csrs.write(SATP, sv39).unwrap();
        // MODE, 16-bit ASID, and PPN all stick.
        assert_eq!(csrs.read(SATP).unwrap(), sv39);

        // Unsupported mode (Sv48 = 9) rejects the entire write without changing ASID or PPN.
        let sv48 = (9 << SATP_MODE_SHIFT) | 0x1_2345;
        csrs.write(SATP, sv48).unwrap();
        assert_eq!(csrs.read(SATP).unwrap(), sv39);

        // TVM traps satp access in S-mode, not in M-mode or on other S CSRs.
        csrs.bitset(MSTATUS, MSTATUS_TVM).unwrap();
        assert!(csrs.read(SATP).is_ok());
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            csrs.read(SATP),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.write(SATP, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert!(csrs.read(SSCRATCH).is_ok());
    }

    #[test]
    fn privilege_and_counteren_gating() {
        let mut csrs = Csrs::new();
        csrs.tick_counters(true, true);
        assert_eq!(csrs.read(CYCLE).unwrap(), 1);
        assert_eq!(csrs.read(TIME).unwrap(), 1);
        assert_eq!(csrs.read(INSTRET).unwrap(), 1);

        // Read-only CSRs reject writes even via bitset/bitclear with mask 0.
        assert_eq!(
            csrs.bitset(CYCLE, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        // All 32 counteren bits (CY/TM/IR + HPM3..HPM31) are writable;
        // reset is 0 so lower modes trap until enabled.
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            csrs.read(MSTATUS),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.read(CYCLE),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        // Enabling bit 0 in mcounteren lets S-mode read cycle, while U-mode
        // still needs scounteren bit 0 as well.
        csrs.privilege = Privilege::Machine;
        csrs.write(MCOUNTEREN, u64::MAX).unwrap();
        assert_eq!(csrs.read(MCOUNTEREN).unwrap(), COUNTEREN_MASK);
        csrs.write(MCOUNTEREN, 1).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(csrs.read(CYCLE).unwrap(), 1);
        assert_eq!(
            csrs.read(INSTRET),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        csrs.privilege = Privilege::User;
        assert_eq!(
            csrs.read(SSTATUS),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.read(CYCLE),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.privilege = Privilege::Supervisor;
        csrs.write(SCOUNTEREN, u64::MAX).unwrap();
        assert_eq!(csrs.read(SCOUNTEREN).unwrap(), COUNTEREN_MASK);
        csrs.write(SCOUNTEREN, 1).unwrap();
        csrs.privilege = Privilege::User;
        assert_eq!(csrs.read(CYCLE).unwrap(), 1);
    }

    #[test]
    fn zihpm_counters_events_and_gating() {
        let mut csrs = Csrs::new();

        // mcountinhibit exposes CY, IR, and HPM3..HPM31; bit 1 (time) stays 0.
        csrs.write(MCOUNTINHIBIT, u64::MAX).unwrap();
        assert_eq!(csrs.read(MCOUNTINHIBIT).unwrap(), MCOUNTINHIBIT_MASK);

        for i in 0..HPM_COUNT {
            let mhpm = MHPMCOUNTER3 + i;
            let hpm = HPMCOUNTER3 + i;
            let event = MHPMEVENT3 + i;
            let bit = 1u64 << (i + 3);
            let pattern = 0x1234_5678_9abc_0000u64 | (i as u64);

            // M-mode: mhpmcounter is 64-bit R/W and shadowed by hpmcounter;
            // hpmcounter rejects writes; unsupported selectors leave the control bits intact.
            csrs.privilege = Privilege::Machine;
            csrs.write(mhpm, pattern).unwrap();
            assert_eq!(csrs.read(mhpm).unwrap(), pattern);
            assert_eq!(csrs.read(hpm).unwrap(), pattern);
            assert_eq!(
                csrs.write(hpm, 0),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
            csrs.write(event, u64::MAX).unwrap();
            assert_eq!(csrs.read(event).unwrap(), MHPMEVENT_CONTROL);

            // S-mode: trapped until mcounteren[i+3] is set; M-only HPM CSRs always trap.
            csrs.write(MCOUNTEREN, 0).unwrap();
            csrs.write(SCOUNTEREN, 0).unwrap();
            csrs.privilege = Privilege::Supervisor;
            assert_eq!(
                csrs.read(mhpm),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
            assert_eq!(
                csrs.read(event),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
            assert_eq!(
                csrs.read(hpm),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );

            csrs.privilege = Privilege::Machine;
            csrs.write(MCOUNTEREN, bit).unwrap();
            csrs.privilege = Privilege::Supervisor;
            assert_eq!(csrs.read(hpm).unwrap(), pattern);
            assert_eq!(
                csrs.write(hpm, 0),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );

            // U-mode: requires both mcounteren[i+3] and scounteren[i+3].
            csrs.privilege = Privilege::User;
            assert_eq!(
                csrs.read(hpm),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
            csrs.privilege = Privilege::Supervisor;
            csrs.write(SCOUNTEREN, bit).unwrap();
            csrs.privilege = Privilege::User;
            assert_eq!(csrs.read(hpm).unwrap(), pattern);
            assert_eq!(
                csrs.write(hpm, 0),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
        }

        // RV32-only high-half HPM CSRs must trap on RV64.
        csrs.privilege = Privilege::Machine;
        for addr in (0xb83..=0xb9f).chain(0xc83..=0xc9f) {
            assert_eq!(
                csrs.read(addr),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
        }
    }

    #[test]
    fn sscofpmf_scountovf_shadows_only_visible_counters() {
        let mut csrs = Csrs::new();
        let illegal = Trap::exception(Exception::IllegalInstr, 0);
        csrs.write(MHPMEVENT3, MHPMEVENT_OF).unwrap();
        csrs.write(MHPMEVENT31, MHPMEVENT_OF).unwrap();
        csrs.write(MCOUNTEREN, 1 << 31).unwrap();
        assert_eq!(csrs.read(SCOUNTOVF), Ok((1 << 31) | (1 << 3)));
        assert_eq!(csrs.write(SCOUNTOVF, 0), Err(illegal));
        assert_eq!(csrs.read(MIP), Ok(0));

        csrs.privilege = Privilege::Supervisor;
        assert_eq!(csrs.read(SCOUNTOVF), Ok(1 << 31));
        csrs.write(SCOUNTEREN, u64::MAX).unwrap();
        assert_eq!(csrs.read(SCOUNTOVF), Ok(1 << 31));
        assert_eq!(csrs.write(SCOUNTOVF, 0), Err(illegal));
        csrs.privilege = Privilege::User;
        assert_eq!(csrs.read(SCOUNTOVF), Err(illegal));
    }

    #[test]
    fn sscofpmf_filters_cycles_and_retirement_by_mode() {
        let mut csrs = Csrs::new();
        for (mode, filter) in [
            (Privilege::Machine, MHPMEVENT_MINH),
            (Privilege::Supervisor, MHPMEVENT_SINH),
            (Privilege::User, MHPMEVENT_UINH),
        ] {
            csrs.reset();
            csrs.write(MHPMEVENT3, HPM_CYCLES | filter).unwrap();
            csrs.write(MHPMEVENT31, HPM_INSTRET | filter).unwrap();
            for privilege in [Privilege::Machine, Privilege::Supervisor, Privilege::User] {
                csrs.privilege = privilege;
                csrs.tick_counters(false, true);
                csrs.tick_counters(true, true);
                assert_eq!(
                    csrs.regs[MHPMCOUNTER3 as usize],
                    if privilege == mode { 0 } else { 2 }
                );
                assert_eq!(
                    csrs.regs[MHPMCOUNTER31 as usize],
                    u64::from(privilege != mode)
                );
                csrs.privilege = Privilege::Machine;
                csrs.write(MHPMCOUNTER3, 0).unwrap();
                csrs.write(MHPMCOUNTER31, 0).unwrap();
            }
        }
        csrs.write(MCOUNTINHIBIT, 1 << 31).unwrap();
        csrs.tick_counters(true, true);
        assert_eq!(csrs.read(MHPMCOUNTER3), Ok(1));
        assert_eq!(csrs.read(MHPMCOUNTER31), Ok(0));
    }

    #[test]
    fn sscofpmf_overflow_acknowledgement_and_rearm_are_independent() {
        let mut csrs = Csrs::new();
        csrs.write(MHPMEVENT3, HPM_CYCLES).unwrap();
        csrs.write(MHPMCOUNTER3, u64::MAX).unwrap();
        assert_eq!(csrs.read(MIP), Ok(0));
        csrs.tick_counters(false, true);
        assert_eq!(csrs.read(HPMCOUNTER3), Ok(0));
        assert_eq!(csrs.read(MHPMEVENT3), Ok(HPM_CYCLES | MHPMEVENT_OF));
        assert_eq!(csrs.read(MIP), Ok(MIP_LCOFIP));

        csrs.bitclear(MIP, MIP_LCOFIP).unwrap();
        csrs.write(MHPMCOUNTER3, u64::MAX).unwrap();
        csrs.tick_counters(true, true);
        csrs.tick_counters(true, true);
        assert_eq!(csrs.read(HPMCOUNTER3), Ok(1));
        assert_eq!(csrs.read(SCOUNTOVF), Ok(1 << 3));
        assert_eq!(csrs.read(MIP), Ok(0));

        csrs.bitclear(MHPMEVENT3, MHPMEVENT_OF).unwrap();
        csrs.write(MHPMCOUNTER3, u64::MAX).unwrap();
        csrs.tick_counters(true, true);
        csrs.write(MHPMEVENT3, 0).unwrap();
        assert_eq!(csrs.read(SCOUNTOVF), Ok(0));
        assert_eq!(csrs.read(MIP), Ok(MIP_LCOFIP));
    }

    #[test]
    fn sscounterenw_all_counter_bits_writable_in_s_mode() {
        let mut csrs = Csrs::new();
        csrs.privilege = Privilege::Supervisor;

        // Sscounterenw requires scounteren bits for all non-RO-zero counters
        // (CY/TM/IR + HPM3..HPM31) to be writable; upper 32 bits stay 0.
        for bit in 0..64u32 {
            let mask = 1u64 << bit;
            let expected = mask & COUNTEREN_MASK;
            csrs.write(SCOUNTEREN, 0).unwrap();
            csrs.bitset(SCOUNTEREN, mask).unwrap();
            assert_eq!(csrs.read(SCOUNTEREN).unwrap(), expected);

            csrs.write(SCOUNTEREN, u64::MAX).unwrap();
            csrs.bitclear(SCOUNTEREN, mask).unwrap();
            assert_eq!(csrs.read(SCOUNTEREN).unwrap(), COUNTEREN_MASK & !mask);
        }

        csrs.privilege = Privilege::User;
        assert_eq!(
            csrs.read(SCOUNTEREN),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.write(SCOUNTEREN, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
    }

    #[test]
    fn fp_csrs_alias_fcsr_and_respect_fs_and_sd() {
        let mut csrs = Csrs::new();

        // FS resets to Off; every FP CSR access traps in M, S, and U modes.
        assert_eq!(csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD), 0);
        for priv_mode in [Privilege::Machine, Privilege::Supervisor, Privilege::User] {
            csrs.privilege = priv_mode;
            for addr in [FFLAGS, FRM, FCSR] {
                assert_eq!(
                    csrs.read(addr),
                    Err(Trap::exception(Exception::IllegalInstr, 0))
                );
                assert_eq!(
                    csrs.write(addr, 0),
                    Err(Trap::exception(Exception::IllegalInstr, 0))
                );
            }
        }

        // SD is read-only: writing SD=1 with non-Dirty FS still reads SD=0, while
        // FS=Dirty sets SD=1 in both mstatus and sstatus.
        csrs.privilege = Privilege::Machine;
        for (fs, expect_sd) in [
            (MSTATUS_FS_OFF, false),
            (MSTATUS_FS_INITIAL, false),
            (MSTATUS_FS_CLEAN, false),
            (MSTATUS_FS_DIRTY, true),
        ] {
            csrs.write(MSTATUS, MSTATUS_SD | fs).unwrap();
            let expected = fs | if expect_sd { MSTATUS_SD } else { 0 };
            assert_eq!(
                csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
                expected
            );
            assert_eq!(
                csrs.read(SSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
                expected
            );
        }

        // Enable FP via sstatus with FS=Initial; reads must not dirty FS.
        csrs.privilege = Privilege::Supervisor;
        csrs.write(SSTATUS, MSTATUS_FS_INITIAL).unwrap();
        assert_eq!(csrs.read(FCSR).unwrap(), 0);
        assert_eq!(csrs.read(FFLAGS).unwrap(), 0);
        assert_eq!(csrs.read(FRM).unwrap(), 0);
        assert_eq!(
            csrs.read(SSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_INITIAL
        );

        // Writes through fflags, frm, and fcsr mask reserved upper bits, preserve
        // sibling fields, allow all 3-bit frm encodings (including reserved 5..=7),
        // and transition FS to Dirty (setting SD=1).
        csrs.privilege = Privilege::User;
        csrs.write(FFLAGS, u64::MAX).unwrap();
        assert_eq!(csrs.read(FFLAGS).unwrap(), FFLAGS_MASK);
        assert_eq!(csrs.read(FRM).unwrap(), 0);
        assert_eq!(csrs.read(FCSR).unwrap(), FFLAGS_MASK);

        csrs.privilege = Privilege::Machine;
        assert_eq!(
            csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_DIRTY | MSTATUS_SD
        );

        // Reset FS to Clean; writing frm dirties FS without disturbing fflags.
        csrs.write(MSTATUS, MSTATUS_FS_CLEAN).unwrap();
        csrs.write(FRM, 0b111).unwrap();
        assert_eq!(csrs.read(FRM).unwrap(), 0b111);
        assert_eq!(csrs.read(FFLAGS).unwrap(), FFLAGS_MASK);
        assert_eq!(csrs.read(FCSR).unwrap(), FCSR_MASK);
        assert_eq!(
            csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_DIRTY | MSTATUS_SD
        );

        // Writing fcsr updates both fields and ignores bits 63:8; writing even a
        // same-valued 0 from Clean still marks FS Dirty.
        csrs.write(FCSR, 0xdead_beef_0000_00a5).unwrap();
        assert_eq!(csrs.read(FCSR).unwrap(), 0xa5);
        assert_eq!(csrs.read(FFLAGS).unwrap(), 0x05);
        assert_eq!(csrs.read(FRM).unwrap(), 0x5);

        csrs.write(FCSR, 0).unwrap();
        csrs.write(MSTATUS, MSTATUS_FS_CLEAN).unwrap();
        csrs.write(FCSR, 0).unwrap();
        assert_eq!(
            csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_DIRTY | MSTATUS_SD
        );
    }

    #[test]
    fn hw_mip_ors_external_seip_without_latching_on_rmw() {
        let mut csrs = Csrs::new();
        csrs.write(MIDELEG, S_INT_MASK).unwrap();
        csrs.write(MIP, MIP_SSIP).unwrap();

        // Hardware asserts MEIP, MTIP, MSIP, and external SEIP.
        csrs.set_hw_mip(MIP_MEIP | MIP_MTIP | MIP_MSIP | MIP_SEIP);
        assert_eq!(
            csrs.read(MIP).unwrap(),
            MIP_SSIP | MIP_MSIP | MIP_MTIP | MIP_SEIP | MIP_MEIP
        );
        assert_eq!(csrs.read(SIP).unwrap(), MIP_SSIP | MIP_SEIP);

        // Clearing SSIP via CSRRC returns the OR'd SEIP in rd, but must NOT
        // latch external SEIP into the software-writable mip.SEIP bit.
        let old = csrs.bitclear(MIP, MIP_SSIP).unwrap();
        assert_ne!(old & MIP_SEIP, 0);
        csrs.set_hw_mip(0);
        assert_eq!(csrs.read(MIP).unwrap(), 0);
        assert_eq!(csrs.read(SIP).unwrap(), 0);
    }

    #[test]
    fn sstc_gating_and_hardware_stip_semantics() {
        let mut csrs = Csrs::new();
        // Sstc is always implemented: stimecmp resets to u64::MAX and menvcfg.STCE resets to 0.
        assert_eq!(csrs.read(STIMECMP).unwrap(), u64::MAX);
        assert_eq!(csrs.read(MENVCFG).unwrap() & MENVCFG_STCE, 0);
        csrs.write(MIDELEG, S_INT_MASK).unwrap();

        // RV32-only stimecmph (0x15d) must trap as illegal instruction on RV64 in all modes.
        for priv_mode in [Privilege::Machine, Privilege::Supervisor, Privilege::User] {
            csrs.privilege = priv_mode;
            assert_eq!(
                csrs.read(0x15d),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
            assert_eq!(
                csrs.write(0x15d, 0),
                Err(Trap::exception(Exception::IllegalInstr, 0))
            );
        }

        // M-mode can always access stimecmp regardless of menvcfg.STCE and mcounteren.TM.
        csrs.privilege = Privilege::Machine;
        csrs.write(STIMECMP, 42).unwrap();
        assert_eq!(csrs.read(STIMECMP).unwrap(), 42);

        // When menvcfg.STCE=0, mip.STIP ignores time >= stimecmp and remains software R/W.
        csrs.regs[TIME as usize] = 100;
        assert_eq!(csrs.read(MIP).unwrap() & MIP_STIP, 0);
        csrs.write(MIP, MIP_STIP).unwrap();
        assert_ne!(csrs.read(MIP).unwrap() & MIP_STIP, 0);
        csrs.write(MIP, 0).unwrap();
        assert_eq!(csrs.read(MIP).unwrap() & MIP_STIP, 0);

        // In S-mode, stimecmp read/write traps unless both menvcfg.STCE and mcounteren.TM are set.
        csrs.write(STIMECMP, u64::MAX).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            csrs.read(STIMECMP),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.write(STIMECMP, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.privilege = Privilege::Machine;
        csrs.write(MENVCFG, MENVCFG_STCE).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            csrs.read(STIMECMP),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.privilege = Privilege::Machine;
        csrs.write(MENVCFG, 0).unwrap();
        csrs.write(MCOUNTEREN, 1 << 1).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            csrs.read(STIMECMP),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        // With both menvcfg.STCE and mcounteren.TM set (even with scounteren=0 and TVM=1),
        // S-mode can access stimecmp; U-mode still traps even with scounteren.TM=1.
        csrs.privilege = Privilege::Machine;
        csrs.write(MENVCFG, MENVCFG_STCE).unwrap();
        csrs.bitset(MSTATUS, MSTATUS_TVM).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(csrs.read(STIMECMP).unwrap(), u64::MAX);
        csrs.write(SCOUNTEREN, 1 << 1).unwrap();
        csrs.privilege = Privilege::User;
        assert_eq!(
            csrs.read(STIMECMP),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.write(STIMECMP, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        // When STCE=1, mip.STIP is driven exclusively by unsigned time >= stimecmp and is RO.
        csrs.privilege = Privilege::Supervisor;
        csrs.regs[TIME as usize] = 100;
        csrs.write(STIMECMP, 105).unwrap();
        assert_eq!(csrs.read(SIP).unwrap() & MIP_STIP, 0);

        csrs.privilege = Privilege::Machine;
        csrs.write(MIP, MIP_STIP).unwrap();
        assert_eq!(csrs.read(MIP).unwrap() & MIP_STIP, 0);

        csrs.regs[TIME as usize] = 105;
        assert_ne!(csrs.read(MIP).unwrap() & MIP_STIP, 0);
        assert_ne!(csrs.effective_mip() & MIP_STIP, 0);

        // CSRRS/CSRRC on mip while STCE=1 must not latch comparator STIP into software mip.
        let old = csrs.bitset(MIP, MIP_SSIP).unwrap();
        assert_ne!(old & MIP_STIP, 0);
        csrs.write(MENVCFG, 0).unwrap();
        assert_eq!(csrs.read(MIP).unwrap() & MIP_STIP, 0);
        assert_ne!(csrs.read(MIP).unwrap() & MIP_SSIP, 0);
        csrs.write(MIP, 0).unwrap();
        csrs.write(MENVCFG, MENVCFG_STCE).unwrap();
        assert_ne!(csrs.read(MIP).unwrap() & MIP_STIP, 0);

        // Re-arming stimecmp clears STIP immediately, including across high-bit unsigned values.
        csrs.privilege = Privilege::Supervisor;
        csrs.write(STIMECMP, 200).unwrap();
        assert_eq!(csrs.read(SIP).unwrap() & MIP_STIP, 0);
        csrs.regs[TIME as usize] = u64::MAX;
        csrs.write(STIMECMP, 0x8000_0000_0000_0000).unwrap();
        assert_ne!(csrs.read(SIP).unwrap() & MIP_STIP, 0);
        csrs.regs[TIME as usize] = 0;
        assert_eq!(csrs.read(SIP).unwrap() & MIP_STIP, 0);
    }

    #[test]
    fn pmp_csrs_warl_locking_and_privilege_checks() {
        let mut csrs = Csrs::new();
        csrs.write(PMPADDR0, u64::MAX).unwrap();
        assert_eq!(csrs.read(PMPADDR0).unwrap(), PMPADDR_MASK);
        // Reserved R=0/W=1 clears R/W/X while keeping A and L; bits 6:5 are RAZ/WI.
        csrs.write(PMPCFG0, 0x7e).unwrap(); // bits 6:5=11, A=NAPOT, X=1, W=1, R=0
        assert_eq!(csrs.read(PMPCFG0).unwrap(), PMPCFG_A_NAPOT as u64);
        csrs.write(PMPCFG0, (PMPCFG_A_NAPOT | PMPCFG_R | PMPCFG_W | PMPCFG_X) as u64)
            .unwrap();
        assert_eq!(csrs.read(PMPCFG0).unwrap(), 0x1f);

        // Odd pmpcfg CSRs are RV32-only and trap on RV64.
        assert_eq!(
            csrs.read(PMPCFG0 + 1),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        // Locking entry 1 as TOR locks both pmpcfg0[15:8], pmpaddr1, and pmpaddr0,
        // while keeping unlocked sibling entry 0 writable.
        csrs.write(PMPADDR0, 0x100).unwrap();
        csrs.write(PMPADDR0 + 1, 0x200).unwrap();
        let entry1 = ((PMPCFG_L | PMPCFG_A_TOR | PMPCFG_R) as u64) << 8;
        csrs.write(PMPCFG0, entry1).unwrap();
        csrs.write(PMPADDR0, 0x300).unwrap();
        csrs.write(PMPADDR0 + 1, 0x400).unwrap();
        csrs.write(PMPCFG0, 0x07).unwrap();
        assert_eq!(csrs.read(PMPADDR0).unwrap(), 0x100);
        assert_eq!(csrs.read(PMPADDR0 + 1).unwrap(), 0x200);
        assert_eq!(csrs.read(PMPCFG0).unwrap(), entry1 | 0x07);

        csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            csrs.read(PMPADDR0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
    }

    #[test]
    fn tvec_epc_mpp_rmw_and_counteren_edge_cases() {
        let mut csrs = Csrs::new();

        // mtvec/stvec retain previous mode bits on reserved modes (2, 3) while updating base.
        for tvec in [MTVEC, STVEC] {
            csrs.write(tvec, 0x8000_0101).unwrap(); // Vectored (1)
            assert_eq!(csrs.read(tvec).unwrap(), 0x8000_0101);
            csrs.write(tvec, 0x8000_0202).unwrap(); // Reserved mode 2 -> retains mode 1
            assert_eq!(csrs.read(tvec).unwrap(), 0x8000_0201);
            csrs.write(tvec, 0x8000_0303).unwrap(); // Reserved mode 3 -> retains mode 1
            assert_eq!(csrs.read(tvec).unwrap(), 0x8000_0301);
            csrs.write(tvec, 0x8000_0400).unwrap(); // Direct (0)
            assert_eq!(csrs.read(tvec).unwrap(), 0x8000_0400);
            csrs.bitset(tvec, 0b11).unwrap(); // Reserved mode 3 -> retains mode 0
            assert_eq!(csrs.read(tvec).unwrap(), 0x8000_0400);
        }

        // mepc/sepc mask bit 0 to 0 while preserving bit 1 (IALIGN=16 with C extension).
        for epc in [MEPC, SEPC] {
            csrs.write(epc, 0x8000_0003).unwrap();
            assert_eq!(csrs.read(epc).unwrap(), 0x8000_0002);
        }

        // bitclear on mstatus producing reserved MPP=0b10 retains prior MPP=Machine (0b11).
        csrs.write(MSTATUS, 3 << MSTATUS_MPP_SHIFT).unwrap();
        csrs.bitclear(MSTATUS, 1 << MSTATUS_MPP_SHIFT).unwrap();
        assert_eq!(
            (csrs.read(MSTATUS).unwrap() & MSTATUS_MPP_MASK) >> MSTATUS_MPP_SHIFT,
            Privilege::Machine as u64
        );

        // U-mode counter access requires BOTH mcounteren and scounteren bits.
        csrs.write(MCOUNTEREN, 0).unwrap();
        csrs.write(SCOUNTEREN, COUNTEREN_MASK).unwrap();
        csrs.privilege = Privilege::User;
        assert_eq!(
            csrs.read(TIME),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        // Unimplemented CSR traps in M-mode.
        csrs.privilege = Privilege::Machine;
        assert_eq!(
            csrs.read(0x3ff),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
    }

    #[test]
    fn ssnpm_pmm_warl_is_local_to_senvcfg() {
        let mut csrs = Csrs::new();
        csrs.write(MSTATEEN0, STATEEN_ENVCFG).unwrap();
        csrs.write(MENVCFG, SENVCFG_PMM_MASK).unwrap();
        assert_eq!(csrs.read(MENVCFG), Ok(0));

        csrs.privilege = Privilege::Supervisor;
        for pmm in [0, 0b10 << 32, 0b11 << 32] {
            csrs.write(SENVCFG, pmm).unwrap();
            assert_eq!(csrs.read(SENVCFG), Ok(pmm));
            // PMM and CBIE can both receive reserved values in the same write.
            let reserved = (0b01 << 32) | (0b10 << ENVCFG_CBIE_SHIFT);
            csrs.write(SENVCFG, reserved | ENVCFG_CBZE).unwrap();
            assert_eq!(csrs.read(SENVCFG), Ok(pmm | ENVCFG_CBZE));
        }
        csrs.bitclear(SENVCFG, 0b10 << 32).unwrap();
        assert_eq!(csrs.read(SENVCFG), Ok(SENVCFG_PMM_16 | ENVCFG_CBZE));
        csrs.reset();
        assert_eq!(csrs.read(SENVCFG), Ok(0));
    }

    #[test]
    fn envcfg_cbo_fields_cbie_warl_and_privilege_checks() {
        let mut csrs = Csrs::new();
        assert_eq!(csrs.read(MENVCFG).unwrap(), 0);
        assert_eq!(csrs.read(SENVCFG).unwrap(), 0);

        for (csr, expected_mask) in [(MENVCFG, MENVCFG_WRITE_MASK), (SENVCFG, SENVCFG_WRITE_MASK)] {
            csrs.write(csr, u64::MAX).unwrap();
            assert_eq!(csrs.read(csr).unwrap(), expected_mask);

            // Valid CBIE values (0b00, 0b01, 0b11) stick.
            for cbie in [0b00u64, 0b01, 0b11] {
                let val = MENVCFG_FIOM | (cbie << ENVCFG_CBIE_SHIFT) | ENVCFG_CBCFE | ENVCFG_CBZE;
                csrs.write(csr, val).unwrap();
                assert_eq!(csrs.read(csr).unwrap(), val);
            }

            // Reserved CBIE=0b10 clears CBIE to 0b00 while keeping sibling fields.
            let with_reserved = MENVCFG_FIOM | (0b10 << ENVCFG_CBIE_SHIFT) | ENVCFG_CBZE;
            csrs.write(csr, with_reserved).unwrap();
            assert_eq!(csrs.read(csr).unwrap(), MENVCFG_FIOM | ENVCFG_CBZE);

            // CSRRS/CSRRC producing CBIE=0b10 also legalize CBIE to 0b00.
            csrs.write(csr, ENVCFG_CBCFE).unwrap();
            csrs.bitset(csr, 0b10 << ENVCFG_CBIE_SHIFT).unwrap();
            assert_eq!(csrs.read(csr).unwrap(), ENVCFG_CBCFE);

            csrs.write(csr, (0b11 << ENVCFG_CBIE_SHIFT) | ENVCFG_CBCFE)
                .unwrap();
            csrs.bitclear(csr, 0b01 << ENVCFG_CBIE_SHIFT).unwrap();
            assert_eq!(csrs.read(csr).unwrap(), ENVCFG_CBCFE);
        }

        // Privilege checks: senvcfg is R/W in S-mode once mstateen0.ENVCFG=1 (even when TVM=1),
        // traps in U-mode; menvcfg traps in S-mode and U-mode.
        csrs.write(MSTATEEN0, STATEEN_ENVCFG).unwrap();
        csrs.bitset(MSTATUS, MSTATUS_TVM).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            csrs.read(MENVCFG),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.write(SENVCFG, ENVCFG_CBZE).unwrap();
        assert_eq!(csrs.read(SENVCFG).unwrap(), ENVCFG_CBZE);

        csrs.privilege = Privilege::User;
        assert_eq!(
            csrs.read(SENVCFG),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.write(SENVCFG, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        // Sstc/Svpbmt/ADUE bits remain writable alongside CBIE legalization on menvcfg.
        csrs.privilege = Privilege::Machine;
        csrs.write(
            MENVCFG,
            MENVCFG_STCE | MENVCFG_PBMTE | MENVCFG_ADUE | (0b10 << ENVCFG_CBIE_SHIFT) | ENVCFG_CBZE,
        )
        .unwrap();
        assert_eq!(
            csrs.read(MENVCFG).unwrap(),
            MENVCFG_STCE | MENVCFG_PBMTE | MENVCFG_ADUE | ENVCFG_CBZE
        );
    }

    #[test]
    fn h_extension_csrs_warl_and_aliases() {
        let mut csrs = Csrs::new();
        assert_ne!(csrs.read(MISA).unwrap() & MISA_H, 0);

        // hstatus resets with VSXL=2, GEILEN=0 keeps VGEIN RO-0, and HUPMM is WARL.
        assert_eq!(csrs.read(HSTATUS).unwrap(), HSTATUS_RESET);
        csrs.write(HSTATUS, u64::MAX).unwrap();
        assert_eq!(
            csrs.read(HSTATUS).unwrap(),
            HSTATUS_WRITE_MASK | HSTATUS_RESET
        );
        // Writing reserved HUPMM=0b01 retains previous HUPMM (0b11) while updating other bits.
        csrs.write(HSTATUS, HSTATUS_HUPMM_RESERVED | HSTATUS_HU)
            .unwrap();
        assert_eq!(
            csrs.read(HSTATUS).unwrap(),
            HSTATUS_RESET | HSTATUS_HUPMM_16 | HSTATUS_HU
        );

        // GEILEN=0: hgeip and hgeie are read-only 0; writing hgeip traps IllegalInstr.
        assert_eq!(csrs.read(HGEIP).unwrap(), 0);
        assert_eq!(
            csrs.write(HGEIP, u64::MAX),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.write(HGEIE, u64::MAX).unwrap();
        assert_eq!(csrs.read(HGEIE).unwrap(), 0);

        // hgatp: Bare/Sv39x4, 14-bit VMID, PPN[1:0] hardwired 0; unsupported mode
        // retains previous MODE while updating VMID and PPN[43:2] (unlike satp/vsatp).
        let sv39x4 = (HGATP_MODE_SV39X4 << HGATP_MODE_SHIFT) | (0x1234 << HGATP_VMID_SHIFT) | 0x8_000f;
        csrs.write(HGATP, sv39x4).unwrap();
        assert_eq!(csrs.read(HGATP).unwrap(), sv39x4 & !0b11);
        let sv48x4 = (9 << HGATP_MODE_SHIFT) | (0x2abc << HGATP_VMID_SHIFT) | 0x4_0007;
        csrs.write(HGATP, sv48x4).unwrap();
        assert_eq!(
            csrs.read(HGATP).unwrap(),
            (HGATP_MODE_SV39X4 << HGATP_MODE_SHIFT) | (0x2abc << HGATP_VMID_SHIFT) | 0x4_0004
        );
        // vsatp rejects unsupported mode whole, matching satp.
        let vs_sv39 = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (0x0042 << SATP_ASID_SHIFT) | 0x8_0001;
        csrs.write(VSATP, vs_sv39).unwrap();
        csrs.write(VSATP, (9 << SATP_MODE_SHIFT) | 0x9_9999).unwrap();
        assert_eq!(csrs.read(VSATP).unwrap(), vs_sv39);

        // hedeleg/hideleg/mideleg masks; mideleg bits 10, 6, 2 are RO-1 and bit 12 is RO-0.
        csrs.write(HEDELEG, u64::MAX).unwrap();
        assert_eq!(csrs.read(HEDELEG).unwrap(), HEDELEG_MASK);
        assert_eq!(csrs.read(HEDELEG).unwrap() & ((1 << 10) | (1 << 11) | (0xf << 20)), 0);
        csrs.write(MIDELEG, 0).unwrap();
        assert_eq!(csrs.read(MIDELEG).unwrap(), MIDELEG_RO_ONE);
        csrs.write(MIDELEG, u64::MAX).unwrap();
        assert_eq!(csrs.read(MIDELEG).unwrap(), S_INT_MASK | MIDELEG_RO_ONE);
        csrs.write(HIDELEG, u64::MAX).unwrap();
        assert_eq!(csrs.read(HIDELEG).unwrap(), VS_INT_MASK);

        // mip/hip/hvip/vsip and mie/hie/vsie aliasing and non-latching RMW.
        csrs.write(MIE, 0).unwrap();
        csrs.write(VSIE, u64::MAX).unwrap();
        assert_eq!(csrs.read(VSIE).unwrap(), VS_INT_MASK >> 1);
        assert_eq!(csrs.read(HIE).unwrap(), VS_INT_MASK);
        assert_eq!(csrs.read(MIE).unwrap(), VS_INT_MASK);
        // Clearing hideleg bit 6 hides VSTIE/VSTIP from vsie/vsip without altering hie.
        csrs.write(HIDELEG, MIP_VSSIP | MIP_VSEIP).unwrap();
        assert_eq!(csrs.read(VSIE).unwrap(), (MIP_VSSIP | MIP_VSEIP) >> 1);

        csrs.write(HIDELEG, VS_INT_MASK).unwrap();
        csrs.write(HVIP, MIP_VSTIP | MIP_VSEIP).unwrap();
        assert_eq!(csrs.read(HIP).unwrap(), MIP_VSTIP | MIP_VSEIP);
        assert_eq!(csrs.read(VSIP).unwrap(), (MIP_VSTIP | MIP_VSEIP) >> 1);
        // CSRRS on vsip/hip must not latch hvip.VSTIP/VSEIP into mip.
        csrs.bitset(VSIP, MIP_SSIP).unwrap();
        assert_eq!(csrs.read(HVIP).unwrap(), VS_INT_MASK);
        csrs.bitclear(HIP, MIP_VSSIP).unwrap();
        assert_eq!(csrs.read(HVIP).unwrap(), MIP_VSTIP | MIP_VSEIP);
        assert_eq!(csrs.regs[MIP as usize] & (MIP_VSTIP | MIP_VSEIP), 0);

        // henvcfg gates PBMTE/STCE/ADUE on menvcfg and enforces CBIE/PMM WARL.
        csrs.write(MENVCFG, 0).unwrap();
        csrs.write(
            HENVCFG,
            MENVCFG_STCE | MENVCFG_PBMTE | MENVCFG_ADUE | ENVCFG_CBZE | SENVCFG_PMM_7,
        )
        .unwrap();
        assert_eq!(csrs.read(HENVCFG).unwrap(), ENVCFG_CBZE | SENVCFG_PMM_7);
        csrs.write(MENVCFG, MENVCFG_STCE | MENVCFG_PBMTE | MENVCFG_ADUE)
            .unwrap();
        csrs.write(
            HENVCFG,
            MENVCFG_STCE
                | MENVCFG_PBMTE
                | MENVCFG_ADUE
                | (ENVCFG_CBIE_RESERVED << ENVCFG_CBIE_SHIFT)
                | SENVCFG_PMM_RESERVED,
        )
        .unwrap();
        assert_eq!(
            csrs.read(HENVCFG).unwrap(),
            MENVCFG_STCE | MENVCFG_PBMTE | MENVCFG_ADUE | SENVCFG_PMM_7
        );
    }

    #[test]
    fn h_extension_vs_swapping_priv_checks_sstc_and_hpm() {
        let mut csrs = Csrs::new();
        csrs.write(SSCRATCH, 0x1111).unwrap();
        csrs.write(VSSCRATCH, 0x2222).unwrap();
        csrs.write(HTIMEDELTA, 100).unwrap();
        csrs.regs[TIME as usize] = 50;

        // VS-mode swaps S CSRs to VS CSRs, shifts time by htimedelta, and raises
        // VirtualInstr for HS/VS-direct CSRs while keeping IllegalInstr for M/RO/unimpl.
        csrs.privilege = Privilege::Supervisor;
        csrs.v = true;
        assert_eq!(csrs.read(SSCRATCH), Ok(0x2222));
        csrs.write(SSCRATCH, 0x3333).unwrap();
        assert_eq!(csrs.regs[SSCRATCH as usize], 0x1111);
        assert_eq!(csrs.regs[VSSCRATCH as usize], 0x3333);

        assert_eq!(
            csrs.read(HSTATUS),
            Err(Trap::exception(Exception::VirtualInstr, 0))
        );
        assert_eq!(
            csrs.read(VSSTATUS),
            Err(Trap::exception(Exception::VirtualInstr, 0))
        );
        assert_eq!(
            csrs.read(MSTATUS),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.write(HGEIP, 0),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.read(0x2ff),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );

        // Counter gating: mcounteren (IllegalInstr) -> hcounteren (VirtualInstr) -> scounteren.
        assert_eq!(
            csrs.read(TIME),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.regs[MCOUNTEREN as usize] = 1 << 1;
        assert_eq!(
            csrs.read(TIME),
            Err(Trap::exception(Exception::VirtualInstr, 0))
        );
        csrs.regs[HCOUNTEREN as usize] = 1 << 1;
        assert_eq!(csrs.read(TIME), Ok(150));
        csrs.privilege = Privilege::User;
        assert_eq!(
            csrs.read(TIME),
            Err(Trap::exception(Exception::VirtualInstr, 0))
        );
        csrs.regs[SCOUNTEREN as usize] = 1 << 1;
        assert_eq!(csrs.read(TIME), Ok(150));

        // TVM traps HS satp/hgatp (IllegalInstr) but has no effect in VS; VTVM traps VS satp (VirtualInstr).
        csrs.regs[MSTATUS as usize] |= MSTATUS_TVM;
        csrs.privilege = Privilege::Supervisor;
        csrs.v = false;
        assert_eq!(
            csrs.read(HGATP),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        assert_eq!(
            csrs.read(SATP),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.v = true;
        assert!(csrs.read(SATP).is_ok());
        csrs.regs[HSTATUS as usize] |= HSTATUS_VTVM;
        assert_eq!(
            csrs.read(SATP),
            Err(Trap::exception(Exception::VirtualInstr, 0))
        );

        // Sstc + H: stimecmp in VS-mode requires menvcfg.STCE/mcounteren.TM (IllegalInstr)
        // and henvcfg.STCE/hcounteren.TM (VirtualInstr), and drives VSTIP via time + htimedelta.
        assert_eq!(
            csrs.read(STIMECMP),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.regs[MENVCFG as usize] |= MENVCFG_STCE;
        assert_eq!(
            csrs.read(STIMECMP),
            Err(Trap::exception(Exception::VirtualInstr, 0))
        );
        csrs.regs[HENVCFG as usize] |= MENVCFG_STCE;
        csrs.write(STIMECMP, 150).unwrap();
        assert_eq!(csrs.regs[VSTIMECMP as usize], 150);
        csrs.regs[HIDELEG as usize] = VS_INT_MASK;
        assert_ne!(csrs.read(SIP).unwrap() & MIP_STIP, 0);
        csrs.write(STIMECMP, 151).unwrap();
        assert_eq!(csrs.read(SIP).unwrap() & MIP_STIP, 0);

        // scountovf masks by mcounteren & hcounteren in VS-mode; VSINH/VUINH filter HPM events.
        csrs.privilege = Privilege::Machine;
        csrs.v = false;
        csrs.write(MHPMEVENT3, MHPMEVENT_OF | MHPMEVENT_VSINH | HPM_CYCLES)
            .unwrap();
        csrs.write(MHPMEVENT3 + 1, MHPMEVENT_OF | MHPMEVENT_VUINH | HPM_CYCLES)
            .unwrap();
        csrs.write(MCOUNTEREN, (1 << 3) | (1 << 4)).unwrap();
        csrs.write(HCOUNTEREN, 1 << 3).unwrap();
        csrs.privilege = Privilege::Supervisor;
        csrs.v = true;
        assert_eq!(csrs.read(SCOUNTOVF), Ok(1 << 3));
        csrs.begin_step();
        csrs.tick_counters(true, false);
        assert_eq!(csrs.regs[MHPMCOUNTER3 as usize], 0);
        assert_eq!(csrs.regs[(MHPMCOUNTER3 + 1) as usize], 1);
        csrs.privilege = Privilege::User;
        csrs.begin_step();
        csrs.tick_counters(true, false);
        assert_eq!(csrs.regs[MHPMCOUNTER3 as usize], 1);
        assert_eq!(csrs.regs[(MHPMCOUNTER3 + 1) as usize], 1);

        // FP/V gating and dirtying require both mstatus and vsstatus when V=1.
        csrs.privilege = Privilege::Supervisor;
        csrs.v = true;
        csrs.regs[MSTATUS as usize] = (csrs.regs[MSTATUS as usize] & !MSTATUS_FS_MASK) | MSTATUS_FS_CLEAN;
        csrs.regs[VSSTATUS as usize] &= !MSTATUS_FS_MASK;
        assert!(!csrs.fp_enabled());
        assert_eq!(
            csrs.read(FCSR),
            Err(Trap::exception(Exception::IllegalInstr, 0))
        );
        csrs.regs[VSSTATUS as usize] |= MSTATUS_FS_CLEAN;
        assert!(csrs.fp_enabled());
        csrs.write(FFLAGS, 1).unwrap();
        assert_eq!(csrs.regs[MSTATUS as usize] & MSTATUS_FS_MASK, MSTATUS_FS_DIRTY);
        assert_eq!(csrs.regs[VSSTATUS as usize] & MSTATUS_FS_MASK, MSTATUS_FS_DIRTY);
        assert_ne!(csrs.read(SSTATUS).unwrap() & MSTATUS_SD, 0);
    }

    #[test]
    fn smstateen_ssstateen_masks_gating_and_h_virtual_traps() {
        let mut csrs = Csrs::new();
        let illegal = Err(Trap::exception(Exception::IllegalInstr, 0));
        let virt = Err(Trap::exception(Exception::VirtualInstr, 0));

        // Reset values are 0; only SE0 and ENVCFG are writable in mstateen0/hstateen0.
        assert_eq!(csrs.read(MSTATEEN0), Ok(0));
        csrs.write(MSTATEEN0, u64::MAX).unwrap();
        assert_eq!(csrs.read(MSTATEEN0), Ok(STATEEN_SE0 | STATEEN_ENVCFG));
        csrs.write(MSTATEEN0, 0).unwrap();
        for n in 1..=3 {
            csrs.write(HSTATEEN0 + n, u64::MAX).unwrap();
            assert_eq!(csrs.read(HSTATEEN0 + n), Ok(0));
            csrs.write(MSTATEEN0 + n, u64::MAX).unwrap();
            assert_eq!(csrs.read(MSTATEEN0 + n), Ok(STATEEN_SE0));
            csrs.write(HSTATEEN0 + n, u64::MAX).unwrap();
            assert_eq!(csrs.read(HSTATEEN0 + n), Ok(STATEEN_SE0));
            // Bit 63 gates the CSRs of the same number only.
            csrs.privilege = Privilege::Supervisor;
            for other in 0..=3 {
                let open = other == n;
                assert_eq!(csrs.read(SSTATEEN0 + other).is_ok(), open);
                assert_eq!(csrs.read(HSTATEEN0 + other).is_ok(), open);
            }
            csrs.privilege = Privilege::Machine;
            csrs.write(MSTATEEN0 + n, 0).unwrap();
            assert_eq!(csrs.read(HSTATEEN0 + n), Ok(0));
        }
        // RV32 high-half mstateen0h..3h and hstateen0h..3h are illegal on RV64.
        for addr in (0x31c..=0x31f).chain(0x61c..=0x61f) {
            assert_eq!(csrs.read(addr), illegal);
        }

        // hstateen0 bits are RO-0 whenever their mstateen0 bit is 0.
        csrs.write(MSTATEEN0, 0).unwrap();
        csrs.write(HSTATEEN0, u64::MAX).unwrap();
        assert_eq!(csrs.read(HSTATEEN0), Ok(0));
        csrs.write(MSTATEEN0, STATEEN_SE0).unwrap();
        csrs.write(HSTATEEN0, u64::MAX).unwrap();
        assert_eq!(csrs.read(HSTATEEN0), Ok(STATEEN_SE0));
        for addr in SSTATEEN0..=SSTATEEN3 {
            csrs.write(addr, u64::MAX).unwrap();
            assert_eq!(csrs.read(addr), Ok(0));
        }

        // HS-mode: senvcfg/henvcfg require mstateen0.ENVCFG; sstateen/hstateen require mstateen0.SE0.
        csrs.write(MSTATEEN0, 0).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(csrs.read(MSTATEEN0), illegal);
        assert_eq!(csrs.read(SENVCFG), illegal);
        assert_eq!(csrs.read(HENVCFG), illegal);
        assert_eq!(csrs.read(SSTATEEN0), illegal);
        assert_eq!(csrs.read(HSTATEEN0), illegal);

        csrs.privilege = Privilege::Machine;
        csrs.write(MSTATEEN0, STATEEN_ENVCFG).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert!(csrs.read(SENVCFG).is_ok());
        assert!(csrs.read(HENVCFG).is_ok());
        assert_eq!(csrs.read(SSTATEEN0), illegal);
        assert_eq!(csrs.read(HSTATEEN0), illegal);

        csrs.privilege = Privilege::Machine;
        csrs.write(MSTATEEN0, STATEEN_SE0).unwrap();
        csrs.privilege = Privilege::Supervisor;
        assert_eq!(csrs.read(SENVCFG), illegal);
        assert!(csrs.read(SSTATEEN0).is_ok());
        assert!(csrs.read(HSTATEEN0).is_ok());

        // U-mode always traps IllegalInstr on sstateen/mstateen/senvcfg even with SE0=1.
        csrs.privilege = Privilege::User;
        for addr in [MSTATEEN0, HSTATEEN0, SSTATEEN0, SSTATEEN3, SENVCFG] {
            assert_eq!(csrs.read(addr), illegal);
        }

        // VS-mode: mstateen0=0 raises IllegalInstr; mstateen0=1 with hstateen0=0 raises VirtualInstr.
        csrs.privilege = Privilege::Machine;
        csrs.write(MSTATEEN0, 0).unwrap();
        csrs.write(HSTATEEN0, 0).unwrap();
        csrs.privilege = Privilege::Supervisor;
        csrs.v = true;
        assert_eq!(csrs.read(SENVCFG), illegal);
        assert_eq!(csrs.read(SSTATEEN0), illegal);
        assert_eq!(csrs.read(HENVCFG), illegal);
        assert_eq!(csrs.read(HSTATEEN0), illegal);

        csrs.regs[MSTATEEN0 as usize] = STATEEN_SE0 | STATEEN_ENVCFG;
        assert_eq!(csrs.read(SENVCFG), virt);
        assert_eq!(csrs.read(SSTATEEN0), virt);
        assert_eq!(csrs.read(HENVCFG), virt);
        assert_eq!(csrs.read(HSTATEEN0), virt);

        csrs.regs[HSTATEEN0 as usize] = STATEEN_SE0 | STATEEN_ENVCFG;
        assert!(csrs.read(SENVCFG).is_ok());
        assert!(csrs.read(SSTATEEN0).is_ok());
        assert_eq!(csrs.read(HENVCFG), virt);
        assert_eq!(csrs.read(HSTATEEN0), virt);

        // VU-mode: VirtualInstr when mstateen0 allows, IllegalInstr when mstateen0 denies.
        csrs.privilege = Privilege::User;
        assert_eq!(csrs.read(SSTATEEN0), virt);
        assert_eq!(csrs.read(SENVCFG), virt);
        csrs.regs[MSTATEEN0 as usize] = 0;
        assert_eq!(csrs.read(SSTATEEN0), illegal);
        assert_eq!(csrs.read(SENVCFG), illegal);
    }
}
