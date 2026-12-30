use super::*;

#[test]
fn decodes_jal_and_negative_immediates() {
    // j +0x50 (0x0500_006f)
    let j = Instr(0x0500_006f);
    assert_eq!(j.opcode(), OPCODE_JAL);
    assert_eq!(j.rd(), 0);
    assert_eq!(j.imm_j(), 0x50);

    // addi x1, x0, -1 (0xfff0_0093)
    let addi = Instr(0xfff0_0093);
    assert_eq!(addi.opcode(), OPCODE_OP_IMM);
    assert_eq!(addi.rd(), 1);
    assert_eq!(addi.imm_i(), -1);
}

#[test]
fn decodes_store_info_for_32bit_and_compressed() {
    // sb x10, -4(x11)
    let sb = Instr(0xfea5_8e23);
    assert_eq!(
        sb.store_info(),
        Some(StoreInfo {
            base: 11,
            src: 10,
            offset: -4,
            len: 1,
        })
    );

    // c.sw x11, 4(x8) -> funct3=110, uimm[5:3]=0, rs1'=0(x8), uimm[2|6]=10, rs2'=3(x11), q=00
    let c_sw = Instr(0xc04c);
    assert_eq!(
        c_sw.store_info(),
        Some(StoreInfo {
            base: 8,
            src: 11,
            offset: 4,
            len: 4,
        })
    );

    // c.sd x11, 208(x10) (0xe96c)
    let c_sd = Instr(0xe96c);
    assert_eq!(
        c_sd.store_info(),
        Some(StoreInfo {
            base: 10,
            src: 11,
            offset: 208,
            len: 8,
        })
    );

    // c.swsp x1, 12(sp) -> funct3=110, uimm[5:2|7:6]=001100, rs2=1, q=10
    let c_swsp = Instr(0xc606);
    assert_eq!(
        c_swsp.store_info(),
        Some(StoreInfo {
            base: 2,
            src: 1,
            offset: 12,
            len: 4,
        })
    );

    // c.sdsp x8, 24(sp) -> funct3=111, uimm[5:3|8:6]=011000, rs2=8, q=10
    let c_sdsp = Instr(0xec22);
    assert_eq!(
        c_sdsp.store_info(),
        Some(StoreInfo {
            base: 2,
            src: 8,
            offset: 24,
            len: 8,
        })
    );

    // c.nop (0x0001) is not a store
    assert_eq!(Instr(0x0001).store_info(), None);
}
