//! Zimt memory tagging, from the rules of the draft. There is no other model of it to
//! check against. Ported from the tests of the project's first simulator, without M, S,
//! the hypervisor, vectors and 7-bit tags.

use riscvalhalla::csr::*;
use riscvalhalla::lockstep::Lockstep;
use riscvalhalla::uart::Uart16550;
use riscvalhalla::{Access, Exception, SingleHart};

const RAM: u64 = 0x8000_0000;
const TABLES: u64 = RAM + 0x4_0000;
/// Backs the pages from virtual address 0.
const PAGES: u64 = RAM + 0x1_0000;
/// Backs the first two pages of the tag table, at `TAGS`.
const TAG_PAGES: u64 = RAM + 0x3_0000;
const TAGS: u64 = 0x4000_0000;

const CODE: u64 = 0;
const EXEMPT: u64 = 0x1000;
const EXEMPT_2: u64 = 0x2000;
const CODE_2: u64 = 0x3000;
const PLAIN: u64 = 0x4000;
const TAGGED: u64 = 0x5000;
const PLAIN_2: u64 = 0x6000;
/// Writable and executable, with MTAG.
const TAGGED_RWX: u64 = 0x7000;

const A0: u32 = 10;
const A1: u32 = 11;
const SP: u32 = 2;

const R: u64 = PTE_R;
const RW: u64 = PTE_R | PTE_W;
const RX: u64 = PTE_R | PTE_X;

const PMM: u64 = SENVCFG_PMM_7;
const MISMATCH: Option<(Exception, u64)> = Some((Exception::SoftwareCheck, 4));

fn mop(funct7: u32, rs2: u32, rs1: u32, rd: u32) -> u32 {
    funct7 << 25 | rs2 << 20 | rs1 << 15 | 0b100 << 12 | rd << 7 | 0x73
}
fn settag(rs1: u32, chunks: u32) -> u32 {
    mop(0b100_0001, chunks - 1, rs1, 0)
}
fn checktag(rs1: u32, chunks: u32) -> u32 {
    mop(0b100_0011, chunks - 1, rs1, 0)
}
fn addtag(rd: u32, rs1: u32, tag: u32) -> u32 {
    mop(0b100_0011, tag, rs1, rd)
}
fn gentag(rd: u32) -> u32 {
    mop(0b100_0011, 0, 0, rd)
}
fn load(funct3: u32, rd: u32, rs1: u32) -> u32 {
    rs1 << 15 | funct3 << 12 | rd << 7 | 0x03
}
fn ld(rd: u32, rs1: u32) -> u32 {
    load(0b011, rd, rs1)
}
fn sd(rs2: u32, rs1: u32) -> u32 {
    rs2 << 20 | rs1 << 15 | 0b011 << 12 | 0x23
}
fn fld(rs1: u32) -> u32 {
    rs1 << 15 | 0b011 << 12 | 0x07
}
fn fsd(rs1: u32) -> u32 {
    rs1 << 15 | 0b011 << 12 | 0x27
}
fn amo(funct5: u32, rs2: u32, rs1: u32, rd: u32) -> u32 {
    funct5 << 27 | rs2 << 20 | rs1 << 15 | 0b011 << 12 | rd << 7 | 0x2f
}
const LR: u32 = 0b00010;
const SC: u32 = 0b00011;
const AMOADD: u32 = 0;
fn cbo(operation: u32, rs1: u32) -> u32 {
    operation << 20 | rs1 << 15 | 0b010 << 12 | 0x0f
}
const INVAL: u32 = 0;
const CLEAN: u32 = 1;
const FLUSH: u32 = 2;
const ZERO: u32 = 4;

fn tagged(vaddr: u64, tag: u64) -> u64 {
    vaddr & u64::MAX >> 4 | tag << 60
}

/// Runs single instructions in U-mode, at `CODE` unless said otherwise.
struct Machine {
    hart: SingleHart,
}

impl Machine {
    fn new() -> Self {
        let mut hart = SingleHart::new();
        hart.csrs.enable_zimt();
        hart.bus.add_ram(RAM, 0x10_0000);
        let mut this = Self { hart };
        // The lower 4 MiB, and the first 2 MiB of the tags.
        this.poke(TABLES, (TABLES + 0x1000) >> 2 | PTE_V);
        this.poke(TABLES + 0x1000, (TABLES + 0x2000) >> 2 | PTE_V);
        this.poke(TABLES + 8, (TABLES + 0x3000) >> 2 | PTE_V);
        this.poke(TABLES + 0x3000, (TABLES + 0x4000) >> 2 | PTE_V);
        for (vaddr, flags) in [
            (CODE, RX),
            (EXEMPT, RX | PTE_MTAG),
            (EXEMPT_2, RX | PTE_MTAG),
            (CODE_2, RX),
            (PLAIN, RW),
            (TAGGED, RW | PTE_MTAG),
            (PLAIN_2, RW),
            (TAGGED_RWX, RW | PTE_X | PTE_MTAG),
        ] {
            this.map(vaddr, PAGES + vaddr, flags);
        }
        this.map(TAGS, TAG_PAGES, RW);
        this.map(TAGS + 0x1000, TAG_PAGES + 0x1000, RW);
        this.hart.csrs.regs[SATP as usize] = SATP_MODE_SV39 << 60 | TABLES >> 12;
        this.csr(MENVCFG, ENVCFG_WRITE_MASK | MENVCFG_PBMTE);
        this.csr(SVITTU, TAGS);
        this.csr(MSTATUS, MSTATUS_FS_MASK);
        this.tagging(true);
        this
    }

    fn tagging(&mut self, on: bool) {
        let mode = if on { SENVCFG_MT_MODE_4 } else { 0 };
        self.csr(SENVCFG, 0b11 << 4 | ENVCFG_CBCFE | ENVCFG_CBZE | PMM | mode);
    }

    fn csr(&mut self, addr: u16, value: u64) {
        self.hart.csrs.privilege = Privilege::Machine;
        self.hart.csrs.write(addr, value).unwrap();
    }

    fn poke(&mut self, paddr: u64, value: u64) {
        self.hart.bus.write(paddr, 8, value, Access::Store).unwrap();
    }

    fn peek(&mut self, paddr: u64) -> u64 {
        self.hart.bus.read(paddr, 8, Access::Load).unwrap()
    }

    /// The page tables end in one page for the lower addresses and one for the tags.
    fn map(&mut self, vaddr: u64, paddr: u64, flags: u64) {
        let table = TABLES + if vaddr >= TAGS { 0x4000 } else { 0x2000 };
        let pte = paddr >> 2 | flags | PTE_V | PTE_U | PTE_A | PTE_D;
        self.poke(table + (vaddr >> 12 & 0x1ff) * 8, pte);
        self.hart.tlb.flush_all();
    }

    /// The tag of an address below 0x40000, in memory.
    fn tag(&mut self, vaddr: u64) -> u64 {
        let byte = self
            .hart
            .bus
            .read(TAG_PAGES + (vaddr >> 5), 1, Access::Load);
        byte.unwrap() >> ((vaddr >> 4 & 1) * 4) & 0xf
    }

    fn run_at(&mut self, pc: u64, insn: u32, a0: u64) -> Option<(Exception, u64)> {
        for (i, half) in [insn & 0xffff, insn >> 16].into_iter().enumerate() {
            let paddr = PAGES + pc + 2 * i as u64;
            self.hart
                .bus
                .write(paddr, 2, half as u64, Access::Store)
                .unwrap();
        }
        self.hart.pc = pc;
        self.hart.csrs.privilege = Privilege::User;
        self.step(a0)
    }

    fn run(&mut self, insn: u32, a0: u64) -> Option<(Exception, u64)> {
        self.run_at(CODE, insn, a0)
    }

    fn step(&mut self, a0: u64) -> Option<(Exception, u64)> {
        self.hart.regs.set(A0 as usize, a0);
        self.hart.regs.set(SP as usize, a0);
        self.hart.step();
        self.hart.last_trap.map(|trap| {
            let cause = [
                Exception::InstrPage,
                Exception::IllegalInstr,
                Exception::LoadAccess,
                Exception::LoadPage,
                Exception::StoreAccess,
                Exception::StorePage,
                Exception::StoreMisalign,
                Exception::SoftwareCheck,
            ]
            .into_iter()
            .find(|&cause| cause as u64 == trap.code);
            (cause.unwrap_or_else(|| panic!("{trap}")), trap.val)
        })
    }

    fn a1(&self) -> u64 {
        self.hart.regs.get(A1 as usize)
    }
}

#[test]
fn csrs_exist_only_when_asked_for() {
    let mut csrs = Csrs::new();
    csrs.disable_zimt();
    csrs.write(SENVCFG, u64::MAX).unwrap();
    assert_eq!(csrs.read(SENVCFG), Ok(SENVCFG_WRITE_MASK));
    for addr in [SVITTU, SENVMTAGEXCLUDE0, SENVMTAGEXCLUDE1] {
        assert!(csrs.read(addr).is_err());
    }

    let mut csrs = Csrs::new();
    let mode = |csrs: &Csrs| csrs.read(SENVCFG).unwrap() & SENVCFG_MT_MODE_MASK;
    // The reserved mode and the one for 7-bit tags leave what was there.
    for old in [0, SENVCFG_MT_MODE_4] {
        for refused in [0b01 << 34, 0b11 << 34] {
            csrs.write(SENVCFG, old).unwrap();
            csrs.write(SENVCFG, refused | PMM).unwrap();
            assert_eq!(csrs.read(SENVCFG), Ok(old | PMM));
        }
    }
    csrs.write(SENVCFG, 0).unwrap();
    assert_eq!(mode(&csrs), 0);
    // S-mode has no tagging.
    csrs.write(MENVCFG, SENVCFG_MT_MODE_4).unwrap();
    assert_eq!(csrs.read(MENVCFG), Ok(0));

    csrs.write(SVITTU, 0x1234_5678_9abc_deff).unwrap();
    assert_eq!(csrs.read(SVITTU), Ok(0x1234_5678_9abc_d000));
    csrs.write(SENVMTAGEXCLUDE0, 0xfffe).unwrap();
    assert_eq!(csrs.read(SENVMTAGEXCLUDE0), Ok(0xfffe));
    csrs.write(SENVMTAGEXCLUDE0, u64::MAX).unwrap();
    assert_eq!(csrs.read(SENVMTAGEXCLUDE0), Ok(0xfffe));
    csrs.write(SENVMTAGEXCLUDE1, u64::MAX).unwrap();
    assert_eq!(csrs.read(SENVMTAGEXCLUDE1), Ok(0));
    csrs.write(MSTATUS, MSTATUS_MTAG_I).unwrap();
    assert_ne!(csrs.read(MSTATUS).unwrap() & MSTATUS_MTAG_I, 0);
    assert_eq!(csrs.read(SSTATUS).unwrap() & MSTATUS_MTAG_I, 0);

    csrs.privilege = Privilege::Supervisor;
    assert!(csrs.read(SVITTU).is_ok());
    csrs.privilege = Privilege::User;
    assert!(csrs.read(SVITTU).is_err());
}

#[test]
fn instructions_without_tagging() {
    let mut m = Machine::new();
    let pointer = 0x1234_5678_9abc_def0;
    // Without Zimt they are Zimop's, and write 0.
    let mut plain = SingleHart::new();
    plain.csrs.disable_zimt();
    plain.bus.add_ram(RAM, 0x1000);
    plain
        .bus
        .write(RAM, 4, addtag(A1, A0, 5) as u64, Access::Store)
        .unwrap();
    plain.pc = RAM;
    plain.regs.set(A0 as usize, pointer);
    plain.regs.set(A1 as usize, 1);
    plain.step();
    assert_eq!((plain.trapped, plain.regs.get(A1 as usize)), (false, 0));

    // With the mode off, or on without pointer masking.
    for senvcfg in [PMM, SENVCFG_MT_MODE_4] {
        m.csr(SENVCFG, senvcfg);
        assert_eq!(m.run(gentag(A1), 0), None);
        assert_eq!(m.a1(), 0);
        assert_eq!(m.run(addtag(A1, A0, 5), pointer), None);
        assert_eq!(m.a1(), pointer);
        assert_eq!(m.run(settag(A0, 4), tagged(TAGGED, 3)), None);
        assert_eq!(m.run(checktag(A0, 4), tagged(TAGGED, 3)), None);
        assert_eq!(m.tag(TAGGED), 0);
        assert_eq!(m.run(ld(A1, A0), TAGGED), None);
    }
}

#[test]
fn gentag_gives_every_tag_that_is_not_excluded() {
    let mut m = Machine::new();
    let mut seen = [0; 16];
    for _ in 0..1600 {
        assert_eq!(m.run(gentag(A1), 0), None);
        assert_eq!(m.a1() << 4, 0);
        seen[(m.a1() >> 60) as usize] += 1;
    }
    assert!(seen.iter().all(|&n| (60..140).contains(&n)), "{seen:?}");

    m.csr(SENVMTAGEXCLUDE0, !(1 << 3 | 1 << 11));
    let mut seen = [0; 16];
    for _ in 0..200 {
        assert_eq!(m.run(gentag(A1), 0), None);
        seen[(m.a1() >> 60) as usize] += 1;
    }
    assert_eq!(seen[3] + seen[11], 200);
    assert!(seen[3] > 60 && seen[11] > 60, "{seen:?}");
}

#[test]
fn addtag_wraps_and_other_mops_write_zero() {
    let mut m = Machine::new();
    assert_eq!(m.run(addtag(A1, A0, 5), tagged(0x1234_5678, 13)), None);
    assert_eq!(m.a1(), tagged(0x1234_5678, 2));
    // SETTAG with an rd, rs2 past 15, and ADDTAG of 0.
    for insn in [
        mop(0b100_0001, 0, A0, A1),
        mop(0b100_0011, 16, A0, A1),
        mop(0b100_0011, 0, A0, A1),
        mop(0b100_0101, 1, A0, A1),
    ] {
        m.hart.regs.set(A1 as usize, 1);
        assert_eq!(m.run(insn, tagged(TAGGED, 6)), None);
        assert_eq!(m.a1(), 0);
    }
    assert_eq!(m.tag(TAGGED), 0);
}

#[test]
fn settag_changes_only_its_chunks() {
    for start in [0, 16] {
        for chunks in 1..=16 {
            let mut m = Machine::new();
            for i in 0..16 {
                m.poke(TAG_PAGES + (TAGGED >> 5) - 64 + 8 * i, u64::MAX);
            }
            // The low bits of the address do not count.
            let pointer = tagged(TAGGED + start + 7, 5);
            assert_eq!(m.run(settag(A0, chunks), pointer), None);
            for i in 0..40 {
                let vaddr = TAGGED - 64 + 16 * i;
                let set = (TAGGED + start..TAGGED + start + 16 * chunks as u64).contains(&vaddr);
                assert_eq!(m.tag(vaddr), if set { 5 } else { 0xf }, "{vaddr:#x}");
            }
            assert_eq!(m.run(checktag(A0, chunks), pointer), None);
            if chunks < 16 {
                assert_eq!(m.run(checktag(A0, chunks + 1), pointer), MISMATCH);
            }
        }
    }
}

#[test]
fn every_kind_of_access_is_checked() {
    let mut m = Machine::new();
    let good = tagged(TAGGED + 0x40, 7);
    let bad = tagged(TAGGED + 0x40, 8);
    assert_eq!(m.run(settag(A0, 4), good), None);
    let accesses = [
        ld(A1, A0),
        load(0, A1, A0),
        sd(A1, A0),
        fld(A0),
        fsd(A0),
        amo(LR, 0, A0, A1),
        amo(SC, A1, A0, A1),
        amo(AMOADD, A1, A0, A1),
        cbo(ZERO, A0),
        0x610c, // c.ld a1, 0(a0)
        0xe10c, // c.sd a1, 0(a0)
    ];
    for insn in accesses {
        let paddr = PAGES + TAGGED + 0x40;
        m.poke(paddr, 0x55);
        assert_eq!(m.run(insn, good), None, "{insn:08x}");
        m.poke(paddr, 0x55);
        assert_eq!(m.run(insn, bad), MISMATCH, "{insn:08x}");
        assert_eq!(m.peek(paddr), 0x55, "{insn:08x}");
    }
    // An SC without a reservation too, which makes no store.
    assert_eq!(m.run(amo(SC, A1, A0, A1), bad), MISMATCH);
    // CBO.ZERO checks all of its block.
    assert_eq!(m.run(settag(A0, 1), tagged(TAGGED + 0x70, 8)), None);
    assert_eq!(m.run(cbo(ZERO, A0), good), MISMATCH);
    // The others change nothing, and are not checked.
    for operation in [INVAL, CLEAN, FLUSH] {
        assert_eq!(m.run(cbo(operation, A0), bad), None);
    }
    // Misaligned atomics never get as far.
    let odd = bad + 1;
    assert_eq!(
        m.run(amo(AMOADD, A1, A0, A1), odd),
        Some((Exception::StoreMisalign, TAGGED + 0x41))
    );
}

#[test]
fn each_chunk_of_an_access_counts() {
    let mut m = Machine::new();
    assert_eq!(m.run(settag(A0, 1), tagged(TAGGED, 7)), None);
    assert_eq!(m.run(settag(A0, 1), tagged(TAGGED + 16, 8)), None);
    assert_eq!(m.run(ld(A1, A0), tagged(TAGGED + 8, 7)), None);
    for tag in [7, 8] {
        assert_eq!(m.run(ld(A1, A0), tagged(TAGGED + 12, tag)), MISMATCH);
    }
    assert_eq!(m.run(ld(A1, A0), tagged(TAGGED + 16, 8)), None);
}

#[test]
fn accesses_relative_to_sp_are_not_checked() {
    let mut m = Machine::new();
    let bad = tagged(TAGGED, 9);
    for insn in [
        ld(A1, SP),
        sd(A1, SP),
        fld(SP),
        amo(AMOADD, A1, SP, A1),
        cbo(ZERO, SP),
        0x6582, // c.ldsp a1, 0(sp)
        0xe02e, // c.sdsp a1, 0(sp)
    ] {
        assert_eq!(m.run(insn, bad), None, "{insn:08x}");
    }
    // But CHECKTAG is, and so is the table.
    assert_eq!(m.run(checktag(SP, 1), bad), MISMATCH);
    assert_eq!(m.run(ld(A1, SP), TAGS), Some((Exception::LoadAccess, TAGS)));
}

#[test]
fn only_tagged_data_pages_are_checked() {
    let mut m = Machine::new();
    for page in [PLAIN, TAGGED_RWX] {
        assert_eq!(m.run(ld(A1, A0), tagged(page, 9)), None);
        assert_eq!(m.run(checktag(A0, 1), tagged(page, 9)), MISMATCH);
    }
    // An access on two pages is checked on both if one is tagged.
    for (first, plain_chunk) in [(PLAIN + 0xffc, PLAIN + 0xff0), (TAGGED + 0xffc, PLAIN_2)] {
        assert_eq!(m.run(settag(A0, 2), tagged(first, 7)), None);
        assert_eq!(m.run(ld(A1, A0), tagged(first, 7)), None);
        assert_eq!(m.run(sd(A1, A0), tagged(first, 7)), None);
        assert_eq!(m.run(settag(A0, 1), tagged(plain_chunk, 1)), None);
        assert_eq!(m.run(ld(A1, A0), tagged(first, 7)), MISMATCH);
        assert_eq!(m.run(sd(A1, A0), tagged(first, 7)), MISMATCH);
    }
}

#[test]
fn code_from_exempt_pages_is_not_checked() {
    let mut m = Machine::new();
    let bad = tagged(TAGGED, 9);
    assert_eq!(m.run_at(EXEMPT, ld(A1, A0), bad), None);
    assert_eq!(m.run_at(EXEMPT, checktag(A0, 1), bad), MISMATCH);
    // On two pages, both must be exempt.
    assert_eq!(m.run_at(CODE + 0xffe, ld(A1, A0), bad), MISMATCH);
    assert_eq!(m.run_at(EXEMPT + 0xffe, ld(A1, A0), bad), None);
    assert_eq!(m.run_at(EXEMPT_2 + 0xffe, ld(A1, A0), bad), MISMATCH);
    // A compressed one is on one page.
    assert_eq!(m.run_at(EXEMPT_2 + 0xffe, 0x610c, bad), None);
    // The table is still out of reach.
    let table = Some((Exception::LoadAccess, TAGS));
    assert_eq!(m.run_at(EXEMPT, ld(A1, A0), TAGS), table);
}

#[test]
fn mtag_is_reserved_without_zimt_and_in_pointers() {
    let mut m = Machine::new();
    m.tagging(false);
    assert_eq!(m.run(ld(A1, A0), TAGGED), None);
    m.hart.csrs.zimt = false;
    m.hart.tlb.flush_all();
    let fault = Some((Exception::LoadPage, TAGGED));
    assert_eq!(m.run(ld(A1, A0), TAGGED), fault);

    let mut m = Machine::new();
    m.poke(TABLES, (TABLES + 0x1000) >> 2 | PTE_V | PTE_MTAG);
    m.hart.tlb.flush_all();
    assert_eq!(m.run(ld(A1, A0), PLAIN), Some((Exception::InstrPage, 0)));
}

#[test]
fn the_table_is_out_of_reach() {
    let mut m = Machine::new();
    // Its end is for the last address of the lower half.
    let end = TAGS + (1 << 33);
    let load = |vaddr| Some((Exception::LoadAccess, vaddr));
    let store = |vaddr| Some((Exception::StoreAccess, vaddr));
    for vaddr in [TAGS, TAGS + 0x1008, end - 8] {
        assert_eq!(m.run(ld(A1, A0), vaddr), load(vaddr));
        assert_eq!(m.run(sd(A1, A0), vaddr), store(vaddr));
        assert_eq!(m.run(settag(A0, 1), vaddr), store(vaddr));
        for operation in [ZERO, CLEAN] {
            assert_eq!(m.run(cbo(operation, A0), vaddr), store(vaddr));
        }
    }
    assert_eq!(m.run(ld(A1, A0), end), Some((Exception::LoadPage, end)));
    m.csr(SVITTU, PLAIN_2);
    m.map(PLAIN_2, TAG_PAGES, RW);
    // An access that only ends there names the first byte that is in it, if the page before
    // is there.
    let before = PLAIN_2 - 0x1000;
    m.map(before, 0, 0);
    let fault = Some((Exception::LoadPage, PLAIN_2 - 4));
    assert_eq!(m.run(ld(A1, A0), PLAIN_2 - 4), fault);
    m.map(before, PAGES + PLAIN, RW);
    assert_eq!(m.run(ld(A1, A0), PLAIN_2 - 4), load(PLAIN_2));
    // Nothing is written if a later chunk is in it.
    assert_eq!(
        m.run(settag(A0, 2), tagged(PLAIN_2 - 16, 5)),
        store(PLAIN_2)
    );
    assert_eq!(m.tag(PLAIN_2 - 16), 0);

    // Another mapping may be read, and without tagging the table is like any other memory.
    let mut m = Machine::new();
    m.map(PLAIN, TAG_PAGES, R);
    assert_eq!(m.run(settag(A0, 1), tagged(TAGGED, 5)), None);
    assert_eq!(m.run(ld(A1, A0), PLAIN + (TAGGED >> 5)), None);
    assert_eq!(m.a1(), 5);
    m.tagging(false);
    assert_eq!(m.run(ld(A1, A0), TAGS), None);
}

#[test]
fn faults_of_the_table_name_the_tag() {
    let mut m = Machine::new();
    // Tags from here on are on the table's second page.
    let far = 0x2_0000;
    let tag = TAGS + 0x1000;
    m.map(far, PAGES + PLAIN, RW | PTE_MTAG);

    m.map(tag, TAG_PAGES + 0x1000, R);
    assert_eq!(m.run(sd(A1, A0), far), None);
    assert_eq!(m.run(settag(A0, 1), far), Some((Exception::StorePage, tag)));
    // Nothing is written if a later page faults.
    let fault = Some((Exception::StorePage, tag));
    assert_eq!(m.run(settag(A0, 16), tagged(far - 0x80, 9)), fault);
    assert_eq!(m.tag(far - 0x80), 0);

    m.map(tag, 0, 0);
    let fault = Some((Exception::LoadPage, tag));
    assert_eq!(m.run(sd(A1, A0), far), fault);
    assert_eq!(m.run(checktag(A0, 1), far), fault);
    // The page of the data comes first.
    m.map(far, 0, 0);
    let fault = Some((Exception::StorePage, far));
    assert_eq!(m.run(sd(A1, A0), far), fault);

    // Nothing is there.
    m.map(far, PAGES + PLAIN, RW | PTE_MTAG);
    m.map(tag, 0x1000_0000, RW);
    let fault = Some((Exception::LoadAccess, tag));
    assert_eq!(m.run(sd(A1, A0), far), fault);
    let fault = Some((Exception::StoreAccess, tag));
    assert_eq!(m.run(settag(A0, 1), far), fault);
    // More is read than the one tag, which I/O does not allow.
    m.hart
        .bus
        .attach(0x1000_0000, 0x1000, Box::new(Uart16550::new()));
    assert_eq!(m.run(settag(A0, 1), far), fault);
    m.map(tag, TAG_PAGES + 0x1000, RW | PTE_PBMT_IO << PTE_PBMT_SHIFT);
    assert_eq!(m.run(settag(A0, 1), far), fault);
    let load_fault = Some((Exception::LoadAccess, tag));
    assert_eq!(m.run(sd(A1, A0), far), load_fault);
    m.map(tag, TAG_PAGES + 0x1000, RW | PTE_PBMT_NC << PTE_PBMT_SHIFT);
    assert_eq!(m.run(settag(A0, 1), far), None);

    // MXR does not make a table readable that can only be executed.
    m.map(tag, TAG_PAGES + 0x1000, PTE_X);
    m.csr(MSTATUS, MSTATUS_MXR);
    let fault = Some((Exception::LoadPage, tag));
    assert_eq!(m.run(checktag(A0, 1), far), fault);
}

#[test]
fn the_upper_half_has_no_tags() {
    let mut m = Machine::new();
    // The tag of the last chunk of the lower half.
    let last = (1 << 38) - 16;
    let tag = TAGS + (last >> 5);
    m.poke(TABLES + (tag >> 30) * 8, (TABLES + 0x5000) >> 2 | PTE_V);
    let table = TABLES + 0x5000 + (tag >> 21 & 0x1ff) * 8;
    m.poke(table, (TABLES + 0x4000) >> 2 | PTE_V);
    m.map(tag, TAG_PAGES, RW);
    assert_eq!(m.run(settag(A0, 1), tagged(last, 4)), None);
    assert_eq!(m.run(checktag(A0, 1), tagged(last, 4)), None);
    let fault = |cause| Some((cause, 1 << 38));
    assert_eq!(
        m.run(settag(A0, 2), tagged(last, 5)),
        fault(Exception::StorePage)
    );
    assert_eq!(m.run(checktag(A0, 1), tagged(last, 4)), None);
    assert_eq!(
        m.run(checktag(A0, 2), tagged(last, 4)),
        fault(Exception::LoadPage)
    );

    // A page of U-mode's there is only of use without MTAG.
    let high = 0xffff_ffff_8000_0000;
    for (mtag, expected) in [(0, None), (PTE_MTAG, Some((Exception::LoadPage, high)))] {
        let pte = RAM >> 2 | RW | mtag | PTE_V | PTE_U | PTE_A | PTE_D;
        m.poke(TABLES + (high >> 30 & 0x1ff) * 8, pte);
        m.hart.tlb.flush_all();
        assert_eq!(m.run(ld(A1, A0), high), expected);
    }
}

#[test]
fn bare_mode_checks_every_page() {
    let mut m = Machine::new();
    m.csr(SATP, 0);
    // The table for RAM is at TAG_PAGES.
    m.csr(SVITTU, TAG_PAGES - (RAM >> 5));
    m.hart
        .bus
        .write(RAM, 4, settag(A0, 1) as u64, Access::Store)
        .unwrap();
    m.hart
        .bus
        .write(RAM + 4, 4, ld(A1, A0) as u64, Access::Store)
        .unwrap();
    let mut at = |pc, a0| {
        m.hart.pc = pc;
        m.hart.csrs.privilege = Privilege::User;
        m.step(a0)
    };
    let data = PAGES + PLAIN;
    assert_eq!(at(RAM, tagged(data, 7)), None);
    assert_eq!(at(RAM + 4, tagged(data, 7)), None);
    assert_eq!(at(RAM + 4, tagged(data, 8)), MISMATCH);
    // It is the table for 2 GiB, of 64 MiB.
    let end = TAG_PAGES + (1 << 26);
    for vaddr in [TAG_PAGES, end - 8] {
        let fault = Some((Exception::LoadAccess, vaddr));
        assert_eq!(at(RAM + 4, vaddr), fault);
    }
    assert_eq!(at(RAM + 4, TAG_PAGES - 8), None);
}

#[test]
fn only_accesses_made_as_user_are_checked() {
    let mut m = Machine::new();
    let bad = tagged(TAGGED, 9);
    let insns = [
        ld(A1, A0),
        settag(A0, 1),
        checktag(A0, 1),
        addtag(A1, A0, 1),
    ];
    for (i, insn) in (0..).zip(insns) {
        let paddr = RAM + 4 * i;
        m.hart
            .bus
            .write(paddr, 4, insn as u64, Access::Store)
            .unwrap();
    }
    let machine = |m: &mut Machine, mstatus, pc, a0| {
        m.csr(MSTATUS, mstatus);
        m.hart.pc = pc;
        m.step(a0)
    };
    // MPP is U.
    assert_eq!(machine(&mut m, MSTATUS_MPRV, RAM, bad), MISMATCH);
    let exempt = MSTATUS_MPRV | MSTATUS_MTAG_I;
    assert_eq!(machine(&mut m, exempt, RAM, bad), None);
    let supervisor = MSTATUS_MPRV | MSTATUS_SUM | 1 << MSTATUS_MPP_SHIFT;
    assert_eq!(machine(&mut m, supervisor, RAM, TAGGED), None);
    // The tag instructions go by the mode itself, and M-mode has no tags.
    for pc in [RAM + 4, RAM + 8] {
        assert_eq!(machine(&mut m, MSTATUS_MPRV, pc, bad), None);
    }
    assert_eq!(m.tag(TAGGED), 0);
    assert_eq!(machine(&mut m, MSTATUS_MPRV, RAM + 12, bad), None);
    assert_eq!(m.a1(), bad);

    // MXR turns pointer masking off.
    m.csr(MSTATUS, MSTATUS_MXR);
    assert_eq!(m.run(ld(A1, A0), TAGGED), None);
    assert_eq!(m.run(settag(A0, 1), tagged(TAGGED, 3)), None);
    assert_eq!(m.run(ld(A1, A0), TAGGED), None);
}

#[test]
fn mismatches_can_go_to_supervisor_mode() {
    let mut m = Machine::new();
    m.csr(MEDELEG, 1 << 18);
    m.csr(STVEC, 0x100);
    assert_eq!(m.run(ld(A1, A0), tagged(TAGGED, 9)), MISMATCH);
    assert_eq!(m.hart.csrs.privilege, Privilege::Supervisor);
    assert_eq!(m.hart.csrs.read(SCAUSE), Ok(18));
    assert_eq!(m.hart.csrs.read(STVAL), Ok(4));
    assert_eq!(m.hart.csrs.read(SEPC), Ok(CODE));
    assert_eq!(m.hart.pc, 0x100);
}

#[test]
fn a_reference_follows() {
    // Some of the tags of the program must be random, and its stores be reported.
    let mut m = Machine::new();
    let program = [
        gentag(A1),
        settag(A1, 16),
        gentag(A1),
        A1 << 20 | A0 << 15 | 0b110 << 12 | A0 << 7 | 0x33, // or a0, a0, a1
        settag(A0, 3),
        sd(A1, A0),
        ld(A1, A0),
        addtag(A0, A0, 1),
        ld(A1, A0),
    ];
    for (i, insn) in (0..).zip(program) {
        let paddr = PAGES + CODE + 4 * i;
        m.hart
            .bus
            .write(paddr, 4, insn as u64, Access::Store)
            .unwrap();
    }
    m.hart.pc = CODE;
    m.hart.csrs.privilege = Privilege::User;
    m.hart.regs.set(A0 as usize, TAGGED);
    // Not where it would start.
    m.run(gentag(A1), TAGGED);
    m.hart
        .bus
        .write(PAGES, 4, program[0] as u64, Access::Store)
        .unwrap();
    m.hart.pc = CODE;
    let mut lockstep = Lockstep::from_option(Some("self"), &m.hart)
        .unwrap()
        .unwrap();
    for i in 0..program.len() {
        let commit = lockstep.step(&mut m.hart).unwrap_or_else(|e| panic!("{e}"));
        let commit = commit.unwrap();
        assert_eq!(commit.trap.is_some(), i == program.len() - 1, "{commit}");
        assert_eq!(
            commit.stores.is_empty(),
            ![1, 4, 5].contains(&i),
            "{commit}"
        );
    }
}

#[test]
fn faults_name_the_pointer_or_the_second_page() {
    let mut m = Machine::new();
    // Not the chunk, nor for CBO.ZERO the block.
    let high = 0xffff_ffff_8000_0000;
    let pte = RAM >> 2 | RW | PTE_MTAG | PTE_V | PTE_U | PTE_A | PTE_D;
    m.poke(TABLES + (high >> 30 & 0x1ff) * 8, pte);
    m.hart.tlb.flush_all();
    let fault = |cause| Some((cause, high + 9));
    assert_eq!(m.run(settag(A0, 2), high + 9), fault(Exception::StorePage));
    assert_eq!(m.run(checktag(A0, 2), high + 9), fault(Exception::LoadPage));
    assert_eq!(m.run(cbo(ZERO, A0), high + 9), fault(Exception::StorePage));
    assert_eq!(m.run(ld(A1, A0), high + 9), fault(Exception::LoadPage));
}

/// The RTL core has the same shift register, and the lockstep tests rely on it.
#[test]
fn gentag_goes_on_until_a_tag_is_permitted() {
    let mut any = Machine::new();
    let mut odd = Machine::new();
    odd.csr(SENVMTAGEXCLUDE0, 0x5555);
    let draw = |m: &mut Machine| {
        assert_eq!(m.run(gentag(A1), 0), None);
        m.a1() >> 60
    };
    let all: Vec<u64> = (0..200).map(|_| draw(&mut any)).collect();
    for expected in all.into_iter().filter(|tag| tag % 2 == 1) {
        assert_eq!(draw(&mut odd), expected);
    }
}
