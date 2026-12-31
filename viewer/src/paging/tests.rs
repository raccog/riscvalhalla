use riscvalhalla::SingleHart;
use riscvalhalla::isa::IsaSubset;
use std::collections::BTreeMap;

use super::*;

const RAM: u64 = 0x8000_0000;
const TABLES: u64 = 8;

fn random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// Mostly right, so that some walks get to a page.
fn random_entry(state: &mut u64) -> u64 {
    let one_in = |state: &mut u64, n: u64| random(state).is_multiple_of(n);
    if one_in(state, 10) {
        return 0;
    }
    let is_page = one_in(state, 2);
    let pa = match random(state) % 4 {
        _ if !is_page => RAM + random(state) % TABLES * PAGE_SIZE,
        0 => RAM,
        1 => RAM + 0x20_0000,
        2 => RAM + 0x8000,
        _ => RAM + random(state) % 1024 * PAGE_SIZE,
    };
    let mut entry = pa >> PAGE_SHIFT << PTE_PPN_SHIFT | PTE_V;
    if is_page {
        entry |= random(state) & (PTE_R | PTE_W | PTE_X | PTE_U | PTE_G | PTE_D);
        entry |= if one_in(state, 8) { 0 } else { PTE_A };
    }
    if one_in(state, 8) {
        entry |= PTE_N;
    }
    if one_in(state, 8) {
        entry |= random(state) & PTE_PBMT_MASK;
    }
    if one_in(state, 8) {
        entry ^= 1 << (random(state) % 64);
    }
    entry
}

/// Against the simulator, which has nothing to say of the way.
#[test]
fn goes_where_the_simulator_goes() {
    let mut state = 1;
    let (mut found, mut sizes, mut wrong) = (0, BTreeMap::new(), BTreeMap::new());
    let mut refused = BTreeMap::new();
    for _ in 0..400 {
        let mut hart = SingleHart::new();
        hart.csrs.narrow(IsaSubset::RTL);
        hart.bus.init_dram(RAM, 4 << 20);
        for at in (0..TABLES * PAGE_SIZE).step_by(8) {
            let entry = random_entry(&mut state);
            hart.bus.write(RAM + at, 8, entry, Access::Store).unwrap();
        }
        let mut registers = Registers {
            privilege: 1,
            ..Registers::default()
        };
        let satp = SATP_MODE_SV39 << SATP_MODE_SHIFT | RAM >> PAGE_SHIFT;
        let menvcfg = random(&mut state) & MENVCFG_PBMTE;
        let mstatus = MSTATUS_RESET | random(&mut state) & (MSTATUS_SUM | MSTATUS_MXR);
        for (addr, value) in [(SATP, satp), (MENVCFG, menvcfg), (MSTATUS, mstatus)] {
            hart.csrs.write(addr, value).unwrap();
            registers.csrs.insert(addr, value);
        }
        let table = Table::of(&registers, Space::Core).unwrap();
        for _ in 0..200 {
            let mut va = (random(&mut state) as i64 >> 25) as u64;
            if random(&mut state).is_multiple_of(50) {
                va ^= 1 << 50;
            }
            let bus = &hart.bus;
            let walk = table.walk(va, |addr| {
                let mut bytes = [0; 8];
                bus.dma_read_bytes(addr, &mut bytes).ok()?;
                Some(u64::from_le_bytes(bytes))
            });
            for access in [Access::Load, Access::Store, Access::Fetch] {
                for mode in [Privilege::User, Privilege::Supervisor] {
                    hart.csrs.privilege = mode;
                    registers.privilege = mode as u8;
                    let page = walk.end.as_ref().ok();
                    let refusal = page.and_then(|page| page.entry.refuses(access, &registers));
                    let expected = page.filter(|_| refusal.is_none()).map(|page| page.pa);
                    let there = hart.translate(va, access).ok();
                    assert_eq!(there, expected, "{va:x}, {access:?}, {mode:?}: {walk:x?}");
                    found += there.is_some() as u32;
                    *refused.entry(refusal).or_insert(0) += 1;
                }
            }
            match walk.end {
                Ok(page) => *sizes.entry(page.size_name()).or_insert(0) += 1,
                Err(why) => {
                    // Not in which level or at which address.
                    let why = why.split(" at ").next().unwrap();
                    let why = ["0", "1", "2"].iter().fold(why.to_string(), |why, level| {
                        why.replace(&format!("level {level} "), "")
                    });
                    *wrong.entry(why).or_insert(0) += 1;
                }
            }
        }
    }
    assert!(found > 1000, "{found}");
    assert_eq!(sizes.len(), 4, "{sizes:?}");
    // Everything that can be wrong.
    assert_eq!(wrong.len(), 12, "{wrong:#?}");
    // And all that a page can refuse, or nothing.
    assert_eq!(refused.len(), 9, "{refused:#?}");
}
