use super::*;
use crate::Access as BusAccess;
use crate::lockstep::Lockstep;

const ENTRY: u64 = 0x8000_0000;

fn run(program: &[u32], isa: &str, privileges: &str) -> Result<(), String> {
    let mut hart = SingleHart::new();
    hart.bus.add_ram(ENTRY, 0x1000);
    for (i, &word) in program.iter().enumerate() {
        let paddr = ENTRY + 4 * i as u64;
        hart.bus
            .write(paddr, 4, word as u64, BusAccess::Store)
            .unwrap();
    }
    hart.pc = ENTRY;
    let reference = SpikeReference::with_isa(&hart, isa, privileges)?;
    let mut lockstep = Lockstep::new(&hart, Box::new(reference));
    // This hart is no partial core: its misa and mstatus say so.
    lockstep.checker().ignore_csr_writes();
    for _ in program {
        lockstep.step(&mut hart).map_err(|d| d.to_string())?;
    }
    Ok(())
}

#[test]
fn a_narrower_spike_checks_a_partial_core() {
    const ADDI: u32 = 0x0070_0293; // addi  t0, zero, 7
    const AUIPC: u32 = 0x0000_0317; // auipc t1, 0
    const SD: u32 = 0x0e53_3e23; // sd    t0, 252(t1)
    const CSRW: u32 = 0x3402_9073; // csrw  mscratch, t0
    const MUL: u32 = 0x0252_83b3; // mul   t2, t0, t0
    const ECALL: u32 = 0x0000_0073;

    let base = [ADDI, AUIPC, SD, CSRW, ECALL];
    for privileges in ["M", "MU", "MSU"] {
        run(&base, "rv64i_zicsr_zifencei", privileges).unwrap();
    }
    run(&[ADDI, MUL], "rv64im_zicsr_zifencei", "M").unwrap();
    let report = run(&[ADDI, MUL], "rv64i_zicsr_zifencei", "M").unwrap_err();
    assert!(report.contains("at step 1"), "{report}");
    assert!(report.contains("next pc:"), "{report}");
}

#[test]
fn every_csr_of_the_hart_exists_in_spike() {
    let hart = SingleHart::new();
    let spike = SpikeReference::new(&hart).unwrap();
    let missing: Vec<u16> = reported_csrs(&hart.csrs)
        .filter(|&addr| spike.csr(addr).is_none())
        .collect();
    assert!(missing.is_empty(), "not compared: {missing:x?}");
}
