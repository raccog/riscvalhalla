//! Boots the microkernel of `kernel/` on two harts of the simulator, and on two RTL cores in
//! lockstep with it. `make kernel-tests` builds the kernel first.

use std::path::Path;

use riscvalhalla::elf::PT_LOAD;
use riscvalhalla::harts::Harts;
use riscvalhalla::isa::IsaSubset;
use riscvalhalla::platform::{DRAM_BASE, DRAM_SIZE, setup_linux_platform};
use riscvalhalla::rtl::{RtlCore, RtlOptions};
use riscvalhalla::{Access, Bus, Elf, Hart};

const HELLO: &str = "hello from the kernel\r\n";
const MAX_STEPS: u64 = 1_000_000;

fn kernel() -> Elf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/kernel.elf");
    Elf::load(&path).unwrap_or_else(|e| panic!("{}: {e}; `make kernel` builds it", path.display()))
}

/// At the kernel's entry point, as after a reset. RAM has junk in it then, so whatever counts on
/// zeroes that the kernel did not write goes wrong here.
fn system(elf: &Elf) -> Hart {
    let mut system = Hart::new();
    let bus = &mut system.bus;
    bus.init_dram(DRAM_BASE, DRAM_SIZE);
    bus.load_bytes_into_dram(DRAM_BASE, &vec![0xa5; DRAM_SIZE as usize])
        .unwrap();
    for segment in &elf.segments {
        if segment.header.kind == PT_LOAD {
            // The data goes on with zeroes for .bss, which are not in the file.
            let data = &segment.data[..segment.header.filesz as usize];
            bus.load_bytes_into_dram(segment.header.paddr, data)
                .unwrap();
        }
    }
    setup_linux_platform(&mut system, 2, None);
    system.csrs.narrow(IsaSubset::RTL);
    assert_eq!(elf.header.entry, DRAM_BASE, "where the cores begin");
    system.pc = elf.header.entry;
    system
}

/// The address of `kernel_main`, where entry.S has done its part.
fn kernel_main(elf: &Elf) -> u64 {
    let table = elf.section(".symtab").expect("no symbols");
    let names = &elf.sections[table.header.link as usize].data;
    let entry = table.data.as_chunks::<24>().0.iter().find(|entry| {
        let name = u32::from_le_bytes(entry[..4].try_into().unwrap()) as usize;
        names[name..].starts_with(b"kernel_main\0")
    });
    u64::from_le_bytes(entry.expect("no kernel_main")[8..16].try_into().unwrap())
}

fn output(bus: &Bus) -> String {
    bus.uart().unwrap().tx_string()
}

#[test]
fn says_hello_in_the_simulator() {
    let elf = kernel();
    let main = kernel_main(&elf);
    let bss = &elf.section(".bss").expect("no .bss").header;
    let mut harts = Harts::new(system(&elf), 2);
    let mut began = false;
    let parked = (0..MAX_STEPS).any(|_| {
        let hart = harts.current();
        if hart.pc == main && !began {
            began = true;
            for addr in bss.addr..bss.addr + bss.size {
                let byte = hart.bus.read(addr, 1, Access::Load);
                assert_eq!(byte, Ok(0), "in .bss, at {addr:#x}");
            }
        }
        let id = hart.id;
        harts.step();
        let hart = harts.hart(id);
        assert!(!hart.trapped, "{:?}", hart.last_trap);
        (0..2).all(|id| harts.hart(id).is_wfi())
    });
    assert!(began, "no hart got to kernel_main");
    assert!(parked, "the harts are not both parked");
    assert_eq!(output(&harts.current().bus), HELLO);
}

#[test]
fn says_hello_on_two_cores() {
    let elf = kernel();
    for latency in [1, 16] {
        let options = RtlOptions {
            harts: 2,
            latency,
            ..RtlOptions::default()
        };
        let mut core = RtlCore::new(system(&elf), &options).unwrap();
        // Until both are asleep.
        while let Some(commit) = core.step().unwrap_or_else(|message| panic!("{message}")) {
            assert!(commit.trap.is_none(), "{commit}");
            if commit.hart != 0 {
                assert!(commit.stores.is_empty(), "core 1 is not parked: {commit}");
            }
            assert!(core.retired < MAX_STEPS, "the cores are not both parked");
        }
        assert_eq!(output(&core.machine.system.bus), HELLO);
    }
}
