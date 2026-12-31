//! The part in machine mode. It sets each core up for the kernel, and then only passes on
//! interrupts from other cores, which the hardware has no way to send to supervisor mode.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use crate::trap::{INTERRUPT, Registers, report};
use crate::{csr, kernel_main, park};

const CLINT: usize = 0x0200_0000;

/// Software interrupts, in `mip` and `mie`.
const MSI: usize = 1 << 3;
const SSI: usize = 1 << 1;

/// The page with the board's secret, which boards have since the SSH server.
pub const SECRET: usize = 0x100b_0000;
static HAS_SECRET: AtomicBool = AtomicBool::new(false);
static MISA: AtomicUsize = AtomicUsize::new(0);
static MVENDORID: AtomicUsize = AtomicUsize::new(0);
static MARCHID: AtomicUsize = AtomicUsize::new(0);
static MIMPID: AtomicUsize = AtomicUsize::new(0);

pub fn has_secret() -> bool {
    HAS_SECRET.load(Relaxed)
}

pub fn misa() -> usize {
    MISA.load(Relaxed)
}

pub fn mvendorid() -> usize {
    MVENDORID.load(Relaxed)
}

pub fn marchid() -> usize {
    MARCHID.load(Relaxed)
}

pub fn mimpid() -> usize {
    MIMPID.load(Relaxed)
}

unsafe extern "C" {
    /// In trap.S.
    fn supervisor_vector();
}

/// The register with which any core, in either mode, interrupts another.
fn msip(core: usize) -> *mut u32 {
    (CLINT + 4 * core) as *mut u32
}

/// Interrupts a core: with a supervisor software interrupt, or if it still waits in entry.S,
/// by having it start.
pub fn interrupt(core: usize) {
    // SAFETY: a register of the CLINT; that of a core which does not exist does nothing. The
    // fence has the other core see all that was written to memory before.
    unsafe {
        core::arch::asm!("fence iorw, iorw");
        msip(core).write_volatile(1);
    }
}

/// Called by entry.S on each core, which then executes MRET.
#[unsafe(no_mangle)]
extern "C" fn machine_setup() {
    if csr::read!("mhartid") == 0 {
        HAS_SECRET.store(can_load(SECRET), Relaxed);
        MISA.store(csr::read!("misa"), Relaxed);
        MVENDORID.store(csr::read!("mvendorid"), Relaxed);
        MARCHID.store(csr::read!("marchid"), Relaxed);
        MIMPID.store(csr::read!("mimpid"), Relaxed);
    }
    // SAFETY: nothing here has an effect on machine mode before that MRET.
    unsafe {
        // Every exception goes to the kernel, but for an ECALL from the kernel itself, as it
        // never asks for anything here. So do the supervisor's software, timer and external
        // interrupts.
        csr::write!("medeleg", 0x4_b1ff);
        csr::write!("mideleg", 0x222);
        csr::write!("mie", MSI);
        // Sstc: the kernel sets its own timer. A program that ran before may have left a time.
        csr::write!("stimecmp", usize::MAX);
        csr::write!("menvcfg", 1usize << 63);
        // The kernel may read cycle, time and instret.
        csr::write!("mcounteren", 0b111);
        // Programs can read only `time`.
        csr::write!("scounteren", 1 << 1);
        csr::write!("sie", 0);
        csr::write!("stvec", supervisor_vector as *const () as usize);
        // Which says that the kernel runs, not a program.
        csr::write!("sscratch", 0);
        // MRET goes to supervisor mode, with interrupts off there.
        csr::write!("mstatus", 1 << 11);
        csr::write!("mepc", kernel_main as *const () as usize);
    }
}

/// Whether there is something at this address, as nothing tells the kernel what the board has. Only
/// for `machine_setup`, which sets what a trap changes, and only for what a load does not change.
fn can_load(address: usize) -> bool {
    let found: usize;
    // SAFETY: a trap goes to the end of this, with the registers as they are, and then the vector is
    // again what it was.
    unsafe {
        core::arch::asm!(
            "la {vector}, 2f",
            "csrrw {vector}, mtvec, {vector}",
            "li {found}, 0",
            "ld {address}, 0({address})",
            "li {found}, 1",
            ".balign 4",
            "2: csrw mtvec, {vector}",
            vector = out(reg) _,
            found = out(reg) found,
            address = inout(reg) address => _,
        );
    }
    found != 0
}

#[unsafe(no_mangle)]
extern "C" fn machine_trap(registers: &Registers) {
    let cause = csr::read!("mcause");
    if cause == INTERRUPT | 3 {
        let own = msip(csr::read!("mhartid"));
        // SAFETY: a register of the CLINT. It is cleared first, as a second interrupt that
        // comes in between would be lost otherwise.
        unsafe {
            own.write_volatile(0);
            csr::set!("mip", SSI);
        }
        return;
    }
    // SAFETY: a trap in the report only stops the core.
    unsafe { csr::write!("mtvec", park as *const () as usize) };
    report(
        csr::read!("mhartid"),
        "machine",
        cause,
        csr::read!("mepc"),
        csr::read!("mtval"),
        registers,
    );
    park()
}
