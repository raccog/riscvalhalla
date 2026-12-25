//! A program that is too long to stand among the tests.

/// Traps in every way that it can. What comes in at the console interrupts it near the end.
#[rustfmt::skip]
pub const TRAPS: [u32; 121] = [
    // Machine mode: traps come back behind the instruction that made them.
    0x00000297, 0x1a828293, // lla t0, m_trap
    0x30529073, // csrw mtvec, t0
    0x00000297, 0x1ac28293, // lla t0, s_trap
    0x10529073, // csrw stvec, t0
    0x0000b2b7, 0x1002829b, // li t0, 0xb100 -- medeleg: ECALL from user mode and the page faults
    0x30229073, // csrw medeleg, t0
    0x22200293, // li t0, 0x222
    0x30329073, // csrw mideleg, t0
    0xfff00293, // li t0, -1
    0x14d29073, // csrw stimecmp, t0
    0x03f29293, // slli t0, t0, 63 -- menvcfg.STCE
    0x30a29073, // csrw menvcfg, t0
    0x30615073, // csrwi mcounteren, 2 -- TM

    // The PLIC gives the UART to supervisor mode, and the UART says when something comes in.
    0x0c0002b7, // lui t0, 0xc000
    0x00100313, // li t1, 1
    0x0262a423, // sw t1, 40(t0)
    0x0c0023b7, // lui t2, 0xc002
    0x40000e13, // li t3, 1024
    0x09c3a023, // sw t3, 128(t2)
    0x100003b7, // lui t2, 0x10000
    0x006380a3, // sb t1, 1(t2)

    // Pages of 1 GiB.
    0x00010297, // auipc t0, 0x10
    0x00c2d293, // srli t0, t0, 12
    0x00c29293, // slli t0, t0, 12
    0x20000337, // lui t1, 0x20000
    0x0c730393, // addi t2, t1, 0xc7
    0x0072b023, // sd t2, 0(t0) -- 0: RAM, to read and write
    0x04b30393, // addi t2, t1, 0x4b
    0x0072b823, // sd t2, 16(t0) -- 80000000: RAM, to read and run
    0x0df30393, // addi t2, t1, 0xdf
    0x0072bc23, // sd t2, 24(t0) -- c0000000: RAM, for user mode
    0x00330393, // addi t2, t1, 0x03
    0x0272b023, // sd t2, 32(t0) -- 100000000: RAM, without A
    0x100003b7, // lui t2, 0x10000
    0x0c738393, // addi t2, t2, 0xc7
    0x0272b423, // sd t2, 40(t0) -- 140000000: nothing, at 40000000
    0x00800393, // li t2, 8
    0x03c39393, // slli t2, t2, 60
    0x00c2de13, // srli t3, t0, 12
    0x01c3e3b3, // or t2, t2, t3
    0x00000073, // ecall
    0x18039073, // csrw satp, t2
    0x00100e13, // li t3, 1
    0x00be1e13, // slli t3, t3, 11
    0x300e1073, // csrw mstatus, t3
    0x00000e97, // auipc t4, 0
    0x010e8e93, // addi t4, t4, 16
    0x341e9073, // csrw mepc, t4
    0x30200073, // mret

    // Supervisor mode.
    0x00100413, // li s0, 1
    0x01e41413, // slli s0, s0, 30
    0x00803503, // ld a0, 8(zero) -- no trap
    0x00043503, // ld a0, 0(s0) -- not mapped
    0x00141493, // slli s1, s0, 1
    0x00a4b023, // sd a0, 0(s1) -- not to be written
    0x00848933, // add s2, s1, s0
    0x00093503, // ld a0, 0(s2) -- of user mode
    0x00241993, // slli s3, s0, 2
    0x0009b503, // ld a0, 0(s3) -- without A
    0x00a41a13, // slli s4, s0, 10
    0x000a3503, // ld a0, 0(s4) -- no address
    0x00898ab3, // add s5, s3, s0
    0x000ab503, // ld a0, 0(s5) -- nothing there
    0x00400293, // li t0, 4
    0x1002b52f, // lr.d a0, (t0) -- not aligned
    0x010000e7, // jalr ra, 16(zero) -- no code
    0x01000893, // li a7, 0x10
    0x00300813, // li a6, 3
    0x00000073, // ecall -- probe_extension
    0x00100073, // ebreak
    0xf1402573, // csrr a0, mhartid
    0xc0051073, // csrw cycle, a0
    0xc0002573, // csrr a0, cycle
    0x5c002573, // csrr a0, 0x5c0
    0x30200073, // mret
    0x02a57553, // fadd.d fa0, fa0, fa0
    0x0040200f, // cbo.zero (zero)
    0x00000000,
    0x00000057, // no instruction of this core
    0x00200293, // li t0, 2
    0x14429073, // csrw sip, t0
    0x10429073, // csrw sie, t0
    0x10029073, // csrw sstatus, t0 -- software interrupt
    0x00000013, // nop
    0x02000293, // li t0, 32
    0x10429073, // csrw sie, t0
    0x14d01073, // csrw stimecmp, zero -- timer interrupt
    0x00000013, // nop
    0x20000293, // li t0, 512
    0x10429073, // csrw sie, t0
    0x104022f3, // wait: csrr t0, sie
    0xfe029ee3, // bnez t0, wait -- until the interrupt of the UART, when something comes in
    0x10001073, // csrw sstatus, zero
    0x00000297, // auipc t0, 0
    0x01428293, // addi t0, t0, 20
    0x008282b3, // add t0, t0, s0 -- where user mode has this
    0x14129073, // csrw sepc, t0
    0x10200073, // sret

    // User mode.
    0x05d00893, // li a7, 93
    0x00000073, // ecall
    0x0004b503, // ld a0, 0(s1) -- of the kernel
    0x10200073, // sret
    0x0000006f, // j .

    // m_trap:
    0x34102ff3, // csrr t6, mepc
    0x004f8f93, // addi t6, t6, 4
    0x341f9073, // csrw mepc, t6
    0x30200073, // mret

    // s_trap: interrupts are over when they are turned off.
    0x14202f73, // csrr t5, scause
    0x020f4063, // bltz t5, off
    0x14102ff3, // csrr t6, sepc
    0x004f8f93, // addi t6, t6, 4
    0xff4f0f13, // addi t5, t5, -12
    0x000f1463, // bnez t5, back
    0x00008f93, // mv t6, ra -- not behind the one that it could not fetch
    0x141f9073, // back -- csrw sepc, t6
    0x10200073, // sret
    0x10401073, // off -- csrw sie, zero
    0x10200073, // sret
];
