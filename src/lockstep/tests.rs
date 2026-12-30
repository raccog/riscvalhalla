use super::*;
use crate::commit::DmaWrite;

const ENTRY: u64 = 0x8000_0000;
const DEVICE: u64 = 0x1000_0000;
const HANDLER: u64 = ENTRY + 0x100;

/// A device that answers reads with a count and pulls no interrupt line.
#[derive(Default)]
struct Ticker {
    reads: u64,
}

impl Device for Ticker {
    fn read(&mut self, _offset: u64, _len: u64) -> Result<u64, BusError> {
        self.reads += 1;
        Ok(self.reads)
    }

    fn write(&mut self, _offset: u64, _len: u64, _value: u64) -> Result<(), BusError> {
        Ok(())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

// Covers each kind of thing a commit reports.
const PROGRAM: [u32; 16] = [
    0x1000_02b7, // lui   t0, 0x10000
    0x0002_b303, // ld    t1, 0(t0)       a device read
    0x0062_b023, // sd    t1, 0(t0)       a device write
    0x0000_0397, // auipc t2, 0
    0x2063_b023, // sd    t1, 512(t2)     a store to RAM
    0x3403_1073, // csrw  mscratch, t1    a CSR write
    0xb000_2e73, // csrr  t3, mcycle      a value only the hart knows
    0xb020_2ef3, // csrr  t4, minstret
    0x0000_6f37, // lui   t5, 6
    0x300f_2073, // csrs  mstatus, t5     turns on FS
    0xf203_0053, // fmv.d.x f0, t1
    0x1050_0073, // wfi
    0xc010_2ff3, // csrr  t6, time
    0x0000_100f, // fence.i
    0x0000_0073, // ecall                 a trap
    0x0000_006f, // j     .
];

fn hart() -> SingleHart {
    let mut hart = SingleHart::new();
    hart.bus.add_ram(ENTRY, 0x1000);
    for (i, &word) in PROGRAM.iter().enumerate() {
        let paddr = ENTRY + 4 * i as u64;
        hart.bus
            .write(paddr, 4, word as u64, Access::Store)
            .unwrap();
    }
    hart.bus.write(HANDLER, 4, 0x6f, Access::Store).unwrap(); // j .
    hart.bus.attach(DEVICE, 0x1000, Box::new(Ticker::default()));
    hart.csrs.write(MTVEC, HANDLER).unwrap();
    hart.pc = ENTRY;
    hart
}

fn checker(hart: &SingleHart) -> Checker {
    Lockstep::new(hart, Box::new(HartReference::new(hart))).checker
}

/// The commits of the program up to its trap.
fn commits() -> Vec<Commit> {
    let mut hart = hart();
    let mut recorder = Recorder::new(&hart);
    let mut commits = Vec::new();
    while commits.last().is_none_or(|c: &Commit| c.trap.is_none()) {
        commits.extend(recorder.step(&mut hart).cloned());
    }
    assert_eq!(commits.len(), PROGRAM.len() - 1);
    commits
}

fn check_all(checker: &mut Checker, commits: &[Commit]) -> Result<(), Box<Divergence>> {
    commits.iter().try_for_each(|c| checker.check(c))
}

#[test]
fn unchanged_commits_agree() {
    let mut checker = checker(&hart());
    check_all(&mut checker, &commits()).unwrap_or_else(|d| panic!("{d}"));
    assert_eq!(checker.steps(), PROGRAM.len() as u64 - 1);
    assert_eq!(checker.resyncs(), 0);
}

#[test]
fn each_kind_of_fault_is_caught_on_its_step() {
    type Fault = fn(&mut Commit);
    let faults: [(&str, usize, Fault, &str); 15] = [
        ("wrong x value", 0, |c| c.x_writes[0].1 ^= 1, "x5:"),
        ("missing x write", 0, |c| c.x_writes.clear(), "x5:"),
        ("extra x write", 4, |c| c.x_writes.push((9, 1)), "x9:"),
        ("wrong f value", 10, |c| c.f_writes[0].1 ^= 1 << 63, "f0:"),
        ("wrong next pc", 0, |c| c.next_pc += 4, "next pc:"),
        ("wrong mode", 0, |c| c.next_privilege = 0, "mode:"),
        ("wrong store data", 4, |c| c.stores[0].data ^= 1, "stores:"),
        (
            "wrong store address",
            4,
            |c| c.stores[0].vaddr += 8,
            "stores:",
        ),
        ("missing store", 4, |c| c.stores.clear(), "stores:"),
        ("missing device access", 1, |c| c.io.clear(), "next pc:"),
        ("wrong device write", 2, |c| c.io[0].data ^= 1, "device:"),
        (
            "extra device access",
            3,
            |c| c.io.push(DeviceAccess::new(DEVICE, 4, 0, false)),
            "device: only the hart",
        ),
        (
            "wrong CSR value",
            5,
            |c| c.csr_writes.iter_mut().for_each(|w| w.1 ^= 2),
            "mscratch:",
        ),
        (
            "missing CSR write",
            5,
            |c| c.csr_writes.retain(|w| w.0 != MSCRATCH),
            "mscratch:",
        ),
        (
            "wrong trap cause",
            14,
            |c| c.trap.as_mut().unwrap().cause = 8,
            "mcause of the trap:",
        ),
    ];
    for (name, step, fault, expected) in faults {
        let mut commits = commits();
        fault(&mut commits[step]);
        let mut checker = checker(&hart());
        let divergence = check_all(&mut checker, &commits).expect_err(name);
        assert_eq!(divergence.order, step as u64, "{name}:\n{divergence}");
        assert!(
            divergence.to_string().contains(expected),
            "{name}: no {expected:?} in\n{divergence}"
        );
    }
}

#[test]
fn a_gap_in_the_commits_is_caught() {
    let mut commits = commits();
    commits.remove(3);
    let divergence = check_all(&mut checker(&hart()), &commits).unwrap_err();
    assert!(divergence.to_string().contains("the step began at"));
}

#[test]
fn without_csr_writes_the_trap_is_still_checked() {
    let mut commits = commits();
    for commit in &mut commits {
        commit.csr_writes.clear();
    }
    let mut lenient = checker(&hart());
    lenient.ignore_csr_writes();
    check_all(&mut lenient, &commits).unwrap_or_else(|d| panic!("{d}"));

    commits.last_mut().unwrap().trap.as_mut().unwrap().tval = 4;
    let mut lenient = checker(&hart());
    lenient.ignore_csr_writes();
    let divergence = check_all(&mut lenient, &commits).unwrap_err();
    assert!(divergence.to_string().contains("mtval of the trap:"));
}

#[test]
fn interrupts_are_taken_when_the_commit_says_the_line_is_up() {
    let mut hart = hart();
    hart.csrs.write(MIE, MIP_MTIP).unwrap();
    hart.csrs.write(MSTATUS, MSTATUS_MIE).unwrap();
    hart.bus
        .attach(0x0200_0000, 0x1_0000, Box::new(crate::Clint::new()));
    let mut lockstep = Lockstep::new(&hart, Box::new(HartReference::new(&hart)));
    // mtimecmp = 5
    hart.bus.write(0x0200_4000, 8, 5, Access::Store).unwrap();
    for _ in 0..20 {
        let commit = lockstep
            .step(&mut hart)
            .unwrap_or_else(|d| panic!("{d}"))
            .expect("no wait before the interrupt");
        if let Some(trap) = commit.trap {
            assert!(trap.interrupt);
            assert_eq!((trap.cause, commit.insn), (7, 0));
            assert_eq!(commit.next_pc, HANDLER);
            return;
        }
    }
    panic!("no interrupt");
}

#[test]
fn device_writes_to_ram_reach_the_reference() {
    let mut commits = commits();
    // As if a device replaced the final `ecall` while the first step ran.
    commits[0].dma.push(DmaWrite {
        paddr: ENTRY + 4 * 14,
        data: 0x0010_0073u32.to_le_bytes().to_vec(), // ebreak
    });
    let divergence = check_all(&mut checker(&hart()), &commits).unwrap_err();
    assert_eq!(divergence.order, 14);
}

#[test]
fn the_log_reads_like_spikes() {
    let log: Vec<String> = commits().iter().map(Commit::to_string).collect();
    assert_eq!(
        log[0],
        "core   0: 3 0x0000000080000000 (0x100002b7) x5  0x0000000010000000"
    );
    assert_eq!(
        log[4],
        "core   0: 3 0x0000000080000010 (0x2063b023) \
         mem 0x000000008000020c 0x0000000000000001"
    );
    assert_eq!(
        log[5],
        "core   0: 3 0x0000000080000014 (0x34031073) c832_mscratch 0x0000000000000001"
    );
    assert_eq!(
        log[14],
        "core   0: exception 11, epc 0x0000000080000038, tval 0x0000000000000000"
    );
}
