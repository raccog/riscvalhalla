use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Exception {
    InstrMisalign = 0,
    InstrAccess = 1,
    IllegalInstr = 2,
    Breakpoint = 3,
    LoadMisalign = 4,
    LoadAccess = 5,
    StoreMisalign = 6,
    StoreAccess = 7,
    UEcall = 8,
    SEcall = 9,
    VSEcall = 10,
    MEcall = 11,
    InstrPage = 12,
    LoadPage = 13,
    StorePage = 15,
    DoubleTrap = 16,
    InstrGuestPage = 20,
    LoadGuestPage = 21,
    VirtualInstr = 22,
    StoreGuestPage = 23,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Interrupt {
    SupervisorSoftware = 1,
    VirtualSupervisorSoftware = 2,
    MachineSoftware = 3,
    SupervisorTimer = 5,
    VirtualSupervisorTimer = 6,
    MachineTimer = 7,
    SupervisorExternal = 9,
    VirtualSupervisorExternal = 10,
    MachineExternal = 11,
    SupervisorGuestExternal = 12,
    LocalCounterOverflow = 13,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trap {
    pub code: u64,
    pub val: u64,
    pub val2: u64,
    pub inst: u64,
    pub gva: bool,
    pub interrupt: bool,
}

impl Trap {
    pub const fn exception(cause: Exception, val: u64) -> Self {
        Self {
            code: cause as u64,
            val,
            val2: 0,
            inst: 0,
            gva: false,
            interrupt: false,
        }
    }

    pub const fn guest_exception(cause: Exception, val: u64, gva: bool) -> Self {
        Self {
            code: cause as u64,
            val,
            val2: 0,
            inst: 0,
            gva,
            interrupt: false,
        }
    }

    pub const fn guest_page_fault(cause: Exception, gva: u64, gpa: u64, inst: u64) -> Self {
        Self {
            code: cause as u64,
            val: gva,
            val2: gpa >> 2,
            inst,
            gva: true,
            interrupt: false,
        }
    }

    pub const fn interrupt(cause: Interrupt) -> Self {
        Self {
            code: cause as u64,
            val: 0,
            val2: 0,
            inst: 0,
            gva: false,
            interrupt: true,
        }
    }

    pub fn cause_name(&self) -> &'static str {
        if self.interrupt {
            match self.code {
                1 => "supervisor software interrupt",
                2 => "virtual supervisor software interrupt",
                3 => "machine software interrupt",
                5 => "supervisor timer interrupt",
                6 => "virtual supervisor timer interrupt",
                7 => "machine timer interrupt",
                9 => "supervisor external interrupt",
                10 => "virtual supervisor external interrupt",
                11 => "machine external interrupt",
                12 => "supervisor guest external interrupt",
                13 => "local counter overflow interrupt",
                _ => "unknown interrupt",
            }
        } else {
            match self.code {
                0 => "instruction address misaligned",
                1 => "instruction access fault",
                2 => "illegal instruction",
                3 => "breakpoint",
                4 => "load address misaligned",
                5 => "load access fault",
                6 => "store/AMO address misaligned",
                7 => "store/AMO access fault",
                8 => "environment call from U-mode",
                9 => "environment call from S-mode",
                10 => "environment call from VS-mode",
                11 => "environment call from M-mode",
                12 => "instruction page fault",
                13 => "load page fault",
                15 => "store/AMO page fault",
                16 => "double trap",
                20 => "instruction guest-page fault",
                21 => "load guest-page fault",
                22 => "virtual instruction",
                23 => "store/AMO guest-page fault",
                _ => "unknown exception",
            }
        }
    }
}

impl fmt::Display for Trap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (tval={:#x})", self.cause_name(), self.val)
    }
}
