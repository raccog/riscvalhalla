use super::*;
use crate::Access;
use crate::isa::IsaSubset;
use crate::platform::{DRAM_BASE, DRAM_SIZE, setup_linux_platform};

/// `tests/soc/smp.c`, which finds out itself whether locks, AMOs and interrupts from one
/// hart to the other work.
#[test]
fn two_harts_work_together() {
    const PROGRAM: &[u8] = include_bytes!("../../tests/support/smp.bin");
    const RESULT: u64 = DRAM_BASE + 8;
    let mut first = Hart::new();
    first.bus.init_dram(DRAM_BASE, DRAM_SIZE);
    setup_linux_platform(&mut first, 2, None);
    first.bus.load_bytes_into_dram(DRAM_BASE, PROGRAM).unwrap();
    first.csrs.narrow(IsaSubset::RTL);
    first.pc = DRAM_BASE;
    let mut harts = Harts::new(first, 2);
    let mut result = 0;
    for _ in 0..20_000 {
        for _ in 0..1000 {
            harts.step();
        }
        result = harts.current().bus.read(RESULT, 8, Access::Load).unwrap();
        if result != 0 {
            break;
        }
    }
    let output = harts.current().bus.uart().unwrap().tx_string();
    assert_eq!(result, 1, "{output}");
}
