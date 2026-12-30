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
    let mut first = SingleHart::new();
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
        result = harts.bus.read(RESULT, 8, Access::Load).unwrap();
        if result != 0 {
            break;
        }
    }
    let output = harts.bus.uart().unwrap().tx_string();
    assert_eq!(result, 1, "{output}");
}

#[test]
fn switching_harts_keeps_the_bus_and_clears_the_incoming_reservation() {
    let mut first = SingleHart::new();
    first.bus.add_ram(0, 64);
    // WFI gives up the rest of the first turn. Hart 1 loops until its turn expires.
    first.bus.write(0, 4, 0x1050_0073, Access::Store).unwrap();
    first.bus.write(4, 4, 0x6f, Access::Store).unwrap();
    let mut machine = Harts::new(first, 2);
    let bus = std::ptr::addr_of!(machine.bus);
    machine.harts[1].pc = 4;
    machine.current().reservation = Some(crate::hart::Reservation {
        address: 16,
        size: 8,
    });
    machine.step();
    assert_eq!(machine.current().id, 1);
    assert!(machine.hart(0).is_waiting());
    assert!(machine.hart(0).reservation.is_some());
    assert!(std::ptr::eq(bus, &machine.bus));
    let (hart, bus) = machine.current_with_bus();
    hart.store(bus, 16, 8, 42).unwrap();
    for _ in 0..TURN {
        machine.step();
    }
    assert_eq!(machine.current().id, 0);
    assert!(machine.current().reservation.is_none());
    let (hart, bus) = machine.current_with_bus();
    assert_eq!(hart.load(bus, 16, 8, Access::Load).unwrap(), 42);
}
