use super::*;
use crate::Access;
use crate::float::{CANONICAL_NAN, INF_MAG};
use crate::regs::VLEN_BYTES;

fn hart() -> Hart {
    let mut h = Hart::new();
    h.bus.add_ram(0, 4);
    h.csrs.write(MSTATUS, MSTATUS_VS_INITIAL).unwrap();
    h
}

// Exercise normal fetch and dispatch, including the shared LOAD/STORE-FP opcodes.
fn exec(h: &mut Hart, word: u32) -> Result<u64, Trap> {
    h.bus.write(0, 4, word as u64, Access::Store).unwrap();
    h.execute()
}

fn illegal(h: &mut Hart, word: u32) {
    assert_eq!(
        exec(h, word),
        Err(Trap::exception(Exception::IllegalInstr, word as u64))
    );
}

fn setvl(h: &mut Hart, avl: u64, ty: u64) -> u64 {
    h.regs.set(11, avl);
    h.regs.set(12, ty);
    assert_eq!(exec(h, 0x80c5_f557), Ok(4)); // vsetvl a0,a1,a2
    assert_eq!(h.csrs.read(VL).unwrap(), h.regs.get(10));
    h.regs.get(10)
}

#[test]
fn vector_state_reset_access_aliases_and_sd() {
    let mut h = hart();
    assert_ne!(h.csrs.read(MISA).unwrap() & MISA_V, 0);
    h.vregs.set(31, 0, 64, u64::MAX);
    h.csrs.write(VCSR, 7).unwrap();
    h.reset(0);
    assert_eq!(h.vregs.get(31, 0, 64), 0);
    for csr in [VL, VTYPE, VLENB, VSTART, VXRM, VXSAT, VCSR] {
        assert!(h.csrs.read(csr).is_err());
        assert!(h.csrs.write(csr, 0).is_err());
    }
    illegal(&mut h, 0x0030_7557); // vsetvli a0,zero,e8,m8
    h.csrs.write(SSTATUS, MSTATUS_VS_CLEAN).unwrap();
    assert_eq!(h.csrs.read(VTYPE).unwrap(), VTYPE_VILL);
    assert_eq!(h.csrs.read(VL).unwrap(), 0);
    assert_eq!(h.csrs.read(VLENB).unwrap(), VLEN_BYTES as u64);
    assert_eq!(h.csrs.read(VCSR).unwrap(), 0);
    for csr in [VL, VTYPE, VLENB] {
        assert!(h.csrs.write(csr, 1).is_err());
    }
    assert_eq!(h.csrs.read(MSTATUS).unwrap() & MSTATUS_SD, 0);
    h.csrs.write(VCSR, u64::MAX).unwrap();
    assert_eq!(h.csrs.read(VXRM).unwrap(), 3);
    assert_eq!(h.csrs.read(VXSAT).unwrap(), 1);
    h.csrs.write(VXRM, 1).unwrap();
    h.csrs.write(VXSAT, 0).unwrap();
    assert_eq!(h.csrs.read(VCSR).unwrap(), 2);
    for csr in [SSTATUS, MSTATUS] {
        let dirty = MSTATUS_SD | MSTATUS_VS_DIRTY;
        assert_eq!(h.csrs.read(csr).unwrap() & dirty, dirty);
    }
    h.csrs.write(VSTART, u64::MAX).unwrap();
    assert_eq!(h.csrs.read(VSTART).unwrap(), VLEN as u64 - 1);
}

#[test]
fn vset_avl_forms_fractional_lmul_and_vill_recovery() {
    let mut h = hart();
    for bad in [4, 0x0d, 0x16, 0x1f, 0x20, 0x100, 1 << 60, VTYPE_VILL] {
        assert_eq!(setvl(&mut h, 8, bad), 0);
        assert_eq!(h.csrs.read(VTYPE).unwrap(), VTYPE_VILL);
        illegal(&mut h, 0x0286_0257); // vadd.vv v4,v8,v12
    }
    h.csrs.write(VSTART, 77).unwrap();
    exec(&mut h, 0x0030_7557).unwrap(); // vsetvli a0,zero,e8,m8
    assert_eq!(h.regs.get(10), VLEN as u64);
    assert_eq!(h.csrs.read(VSTART).unwrap(), 0);
    assert_eq!(setvl(&mut h, 5, 0xc5), 4); // e8,mf8,ta,ma
    assert_eq!(h.csrs.read(VTYPE).unwrap(), 0xc5);
    exec(&mut h, 0xc003_f557).unwrap(); // vsetivli a0,7,e8,m1
    assert_eq!(h.regs.get(10), 7);
    exec(&mut h, 0x0090_7057).unwrap(); // vsetvli zero,zero,e16,m2
    assert_eq!(h.csrs.read(VL).unwrap(), 7);
    exec(&mut h, 0x0110_7057).unwrap(); // vsetvli zero,zero,e32,m2 changes VLMAX
    assert_eq!(h.csrs.read(VTYPE).unwrap(), VTYPE_VILL);
    assert_eq!(h.csrs.read(VL).unwrap(), 0);
}

#[test]
fn masked_arithmetic_restart_and_illegal_groups() {
    let mut h = hart();
    setvl(&mut h, 4, 0);
    h.vregs.set(0, 0, 8, 0b1101);
    h.vregs.set(4, 0, 64, u64::MAX);
    h.vregs.set(8, 0, 32, 0x0403_0201);
    h.vregs.set(12, 0, 32, 0x0101_0101);
    h.csrs.write(VSTART, 1).unwrap();
    illegal(&mut h, 0x0286_2257); // vredsum.vs with nonzero vstart
    assert_eq!(h.csrs.read(VSTART).unwrap(), 1);
    exec(&mut h, 0x0086_0257).unwrap(); // vadd.vv v4,v8,v12,v0.t
    assert_eq!(h.csrs.read(VSTART).unwrap(), 0);
    assert_eq!(h.vregs.get(4, 0, 64), 0xffff_ffff_0504_ffff);
    h.csrs.write(VSTART, 1).unwrap();
    exec(&mut h, 0x4205_6257).unwrap(); // vmv.s.x v4,a0 cannot overwrite a prestart element
    assert_eq!(h.vregs.get(4, 0, 8), 255);
    assert_eq!(h.csrs.read(VSTART).unwrap(), 0);
    illegal(&mut h, 0x0086_0057); // masked vadd into v0
    setvl(&mut h, 0, 1); // e8,m2
    illegal(&mut h, 0x0286_02d7); // vadd.vv v5,v8,v12, unaligned even with vl=0
    illegal(&mut h, 0xc246_2257); // vwaddu.vv v4,v4,v12, low half overlaps
    exec(&mut h, 0x4240_2557).unwrap(); // vmv.x.s a0,v4 ignores vl and sign extends
    assert_eq!(h.regs.get(10), u64::MAX);
    setvl(&mut h, 64, 1);
    h.vregs.set(6, 63, 8, 255);
    h.vregs.set(12, 63, 8, 1);
    exec(&mut h, 0xc266_2257).unwrap(); // vwaddu.vv v4,v6,v12, high half overlaps
    assert_eq!(h.vregs.get(4, 63, 16), 256);
}

#[test]
fn vnclip_rounding_masked_and_sticky_saturation() {
    let mut h = hart();
    setvl(&mut h, 2, 0);
    h.vregs.set(0, 0, 8, 1);
    h.vregs.set(8, 0, 16, 5);
    h.vregs.set(8, 1, 16, 256);
    for (rm, expected) in [3, 2, 2, 3].into_iter().enumerate() {
        h.csrs.write(VXRM, rm as u64).unwrap();
        exec(&mut h, 0xbc80_b257).unwrap(); // vnclip.wi v4,v8,1,v0.t
        assert_eq!(h.vregs.get(4, 0, 8), expected);
        assert_eq!(h.csrs.read(VXSAT).unwrap(), 0);
    }
    h.vregs.set(0, 0, 8, 3);
    exec(&mut h, 0xbc80_b257).unwrap();
    assert_eq!(h.vregs.get(4, 1, 8), 127);
    h.vregs.set(8, 1, 16, 0);
    exec(&mut h, 0xbc80_b257).unwrap();
    assert_eq!(h.csrs.read(VCSR).unwrap(), 7);
}

#[test]
fn segment_fault_resumes_at_the_faulting_segment() {
    let mut h = hart();
    setvl(&mut h, 3, 0);
    h.bus.insert_ram(0x1000, vec![1, 2, 3, 4, 5]);
    h.regs.set(10, 0x1000);
    let load = 0x2205_0207; // vlseg2e8.v v4,(a0)
    assert_eq!(
        exec(&mut h, load),
        Err(Trap::exception(Exception::LoadAccess, 0x1005))
    );
    assert_eq!(h.csrs.read(VSTART).unwrap(), 2);
    assert_eq!(h.vregs.get(4, 0, 32), 0x0301);
    assert_eq!(h.vregs.get(5, 0, 32), 0x0402);
    h.bus.insert_ram(0x1005, vec![6]);
    h.store(0x1000, 1, 99).unwrap();
    exec(&mut h, load).unwrap();
    assert_eq!(h.csrs.read(VSTART).unwrap(), 0);
    assert_eq!(h.vregs.get(4, 0, 32), 0x050301);
    assert_eq!(h.vregs.get(5, 0, 32), 0x060402);
    h.regs.set(10, 0x1005);
    assert_eq!(
        exec(&mut h, 0x0205_0227),
        Err(Trap::exception(Exception::StoreAccess, 0x1006))
    ); // vse8.v
    assert_eq!(h.csrs.read(VSTART).unwrap(), 1);
    assert_eq!(h.load(0x1005, 1, Access::Load).unwrap(), 1);
}

#[test]
fn fault_only_first_trims_vl_and_masked_access_never_faults() {
    let mut h = hart();
    setvl(&mut h, 4, 0);
    h.bus.insert_ram(0x1000, vec![1, 2, 3]);
    h.regs.set(10, 0x1000);
    h.vregs.set(0, 0, 8, 7);
    exec(&mut h, 0x0105_0207).unwrap(); // vle8ff.v v4,(a0),v0.t
    assert_eq!(h.csrs.read(VL).unwrap(), 4);
    exec(&mut h, 0x2305_0207).unwrap(); // vlseg2e8ff.v v4,(a0)
    assert_eq!(h.csrs.read(VL).unwrap(), 1);
    assert_eq!(h.csrs.read(VSTART).unwrap(), 0);
    assert_eq!(h.vregs.get(4, 0, 16), 0x0201);
    assert_eq!(h.vregs.get(5, 0, 16), 2);
    h.regs.set(10, 0x2000);
    assert_eq!(
        exec(&mut h, 0x0305_0207),
        Err(Trap::exception(Exception::LoadAccess, 0x2000))
    );
}

#[test]
fn whole_register_spills_ignore_vill_and_mask_loads_restart_in_bytes() {
    let mut h = hart();
    h.bus.insert_ram(0x1000, (0..128).collect());
    h.regs.set(10, 0x1000);
    exec(&mut h, 0x2285_0207).unwrap(); // vl2re8.v v4,(a0)
    h.regs.set(10, 0x1040);
    exec(&mut h, 0x2285_0227).unwrap(); // vs2r.v v4,(a0)
    assert_eq!(h.load(0x107e, 2, Access::Load).unwrap(), 0x3f3e);
    assert_eq!(h.csrs.read(VTYPE).unwrap(), VTYPE_VILL);
    setvl(&mut h, 9, 0);
    h.csrs.write(VSTART, 1).unwrap();
    h.regs.set(10, 0x1010);
    exec(&mut h, 0x02b5_0207).unwrap(); // vlm.v v4,(a0)
    assert_eq!(h.vregs.get(4, 0, 32), 0x0302_1100);
}

#[test]
fn vector_fp_gates_fs_boxes_scalars_and_accrues_only_active_flags() {
    let mut h = hart();
    setvl(&mut h, 2, 0x10);
    let div = 0x8086_1257; // vfdiv.vv v4,v8,v12,v0.t
    illegal(&mut h, div);
    h.csrs
        .write(MSTATUS, MSTATUS_VS_CLEAN | MSTATUS_FS_CLEAN)
        .unwrap();
    h.vregs.set(0, 0, 8, 1);
    h.vregs.set(8, 0, 32, 1f32.to_bits() as u64);
    h.vregs.set(12, 0, 32, 2f32.to_bits() as u64);
    exec(&mut h, div).unwrap();
    assert_eq!(h.vregs.get(4, 0, 32), 0.5f32.to_bits() as u64);
    assert_eq!(h.csrs.read(FFLAGS).unwrap(), 0);
    let status = h.csrs.read(MSTATUS).unwrap();
    assert_eq!(status & MSTATUS_FS_MASK, MSTATUS_FS_CLEAN);
    assert_eq!(status & MSTATUS_VS_MASK, MSTATUS_VS_DIRTY);
    h.vregs.set(0, 0, 8, 3);
    h.vregs.set(12, 0, 32, 0);
    exec(&mut h, div).unwrap();
    assert_eq!(h.csrs.read(FFLAGS).unwrap(), FFLAGS_NV | FFLAGS_DZ);
    assert_eq!(
        h.csrs.read(MSTATUS).unwrap() & MSTATUS_FS_MASK,
        MSTATUS_FS_DIRTY
    );
    exec(&mut h, 0x4240_1557).unwrap(); // vfmv.f.s fa0,v4
    assert_eq!(h.fregs.get(10), nan_box_f32(INF_MAG));
    h.fregs.set(10, 1f32.to_bits() as u64);
    exec(&mut h, 0x5e05_5257).unwrap(); // vfmv.v.f v4,fa0, unboxed
    assert_eq!(h.vregs.get(4, 0, 32), CANONICAL_NAN as u64);
    h.csrs.write(FRM, 5).unwrap();
    illegal(&mut h, div);
}

#[test]
fn fp_conversions_check_both_widths_and_round_to_odd() {
    let mut h = hart();
    h.csrs
        .write(MSTATUS, MSTATUS_VS_INITIAL | MSTATUS_FS_INITIAL)
        .unwrap();
    setvl(&mut h, 1, 8);
    illegal(&mut h, 0x0286_1257); // vfadd.vv would require Zvfh
    h.vregs.set(8, 0, 16, 0xfffe);
    exec(&mut h, 0x4a85_9257).unwrap(); // vfwcvt.f.x.v v4,v8
    assert_eq!(h.vregs.get(4, 0, 32), (-2f32).to_bits() as u64);
    h.vregs.set(8, 0, 32, 32768f32.to_bits() as u64);
    exec(&mut h, 0x4a88_9257).unwrap(); // vfncvt.x.f.w v4,v8
    assert_eq!(h.vregs.get(4, 0, 16), 32767);
    assert_eq!(h.csrs.read(FFLAGS).unwrap(), FFLAGS_NV);
    setvl(&mut h, 1, 0x10);
    h.vregs.set(8, 0, 64, 1f64.to_bits() + 1);
    exec(&mut h, 0x4a8a_9257).unwrap(); // vfncvt.rod.f.f.w v4,v8
    assert_eq!(h.vregs.get(4, 0, 32), 1f32.to_bits() as u64 + 1);
    assert_eq!(h.csrs.read(FFLAGS).unwrap(), FFLAGS_NV | FFLAGS_NX);
}

#[test]
fn vector_estimates_normalize_subnormals_and_signal_overflow() {
    let mut h = hart();
    h.csrs
        .write(MSTATUS, MSTATUS_VS_INITIAL | MSTATUS_FS_INITIAL)
        .unwrap();
    setvl(&mut h, 4, 0x10);
    for (i, bits) in [0x0071_8abc, 0x7f76_5432, 1, 0x8000_0000]
        .into_iter()
        .enumerate()
    {
        h.vregs.set(8, i, 32, bits);
    }
    exec(&mut h, 0x4e82_1257).unwrap(); // vfrsqrt7.v v4,v8
    assert_eq!(h.vregs.get(4, 0, 32), 0x5f08_0000);
    assert_eq!(h.vregs.get(4, 1, 32), 0x1f82_0000);
    assert_eq!(h.vregs.get(4, 3, 32), 0xff80_0000);
    assert_eq!(h.csrs.read(FFLAGS).unwrap(), FFLAGS_DZ);
    exec(&mut h, 0x4e82_9257).unwrap(); // vfrec7.v v4,v8
    assert_eq!(h.vregs.get(4, 0, 32), 0x7e90_0000);
    assert_eq!(h.vregs.get(4, 1, 32), 0x0021_4000);
    assert_eq!(h.vregs.get(4, 2, 32), INF_MAG as u64);
    assert_eq!(
        h.csrs.read(FFLAGS).unwrap(),
        FFLAGS_DZ | FFLAGS_NX | FFLAGS_OF
    );
}

#[test]
fn packed_comparison_drives_compression_and_masked_reduction() {
    let mut h = hart();
    setvl(&mut h, 4, 0);
    h.vregs.set(8, 0, 32, 0x80_7f_ff_00);
    exec(&mut h, 0x768f_b057).unwrap(); // vmsle.vi v0,v8,-1
    assert_eq!(h.vregs.get(0, 0, 8), 0b1010);
    h.vregs.set(4, 0, 32, 0x1234_5678);
    exec(&mut h, 0x5e80_2257).unwrap(); // vcompress.vm v4,v8,v0
    assert_eq!(h.vregs.get(4, 0, 32), 0x1234_80ff);
    h.vregs.set(12, 0, 8, 2);
    exec(&mut h, 0x0086_2257).unwrap(); // vredsum.vs v4,v8,v12,v0.t
    assert_eq!(h.vregs.get(4, 0, 8), 0x81);
    // A gather can read past vl but cannot read past VLMAX.
    h.vregs.set(8, 4, 8, 42);
    h.vregs.set(12, 0, 32, 0x03_01_20_04);
    exec(&mut h, 0x3286_0257).unwrap(); // vrgather.vv v4,v8,v12
    assert_eq!(h.vregs.get(4, 0, 32), 0x80ff_002a);
}

#[test]
fn strided_load_and_masked_store_use_byte_offsets() {
    let mut h = hart();
    setvl(&mut h, 3, 8);
    h.bus.insert_ram(0x1000, vec![1, 2, 3, 4, 5, 6]);
    h.regs.set(10, 0x1004);
    h.regs.set(11, (-2i64) as u64);
    exec(&mut h, 0x0ab5_5207).unwrap(); // vlse16.v v4,(a0),a1
    assert_eq!(h.vregs.get(4, 0, 64), 0x0201_0403_0605);
    h.regs.set(10, 0x1000);
    h.vregs.set(0, 0, 8, 0b101);
    h.vregs.set(8, 0, 32, 0x04_ff_00);
    exec(&mut h, 0x0485_0227).unwrap(); // vsuxei8.v v4,(a0),v8,v0.t
    assert_eq!(h.load(0x1000, 4, Access::Load).unwrap(), 0x0403_0605);
    assert_eq!(h.load(0x1004, 2, Access::Load).unwrap(), 0x0201);
}

fn encode_v(funct6: u32, vm: u32, vs2: u32, rs1: u32, funct3: u32, vd: u32) -> u32 {
    (funct6 << 26) | (vm << 25) | (vs2 << 20) | (rs1 << 15) | (funct3 << 12) | (vd << 7) | OPCODE_VECTOR
}

#[test]
fn zvbb_bitmanip_rotates_and_widening_shifts() {
    let mut h = hart();

    // SEW=16, LMUL=1, VL=2
    setvl(&mut h, 2, 8);
    h.vregs.set(8, 0, 16, 0x1234);
    h.vregs.set(8, 1, 16, 0x0000);
    h.vregs.set(12, 0, 16, 0x0f0f);
    h.vregs.set(12, 1, 16, 0xffff);

    // vandn.vv / vandn.vx: vs2 & ~vs1
    exec(&mut h, encode_v(0x01, 1, 8, 12, OPIVV, 4)).unwrap();
    assert_eq!(h.vregs.get(4, 0, 16), 0x1030);
    assert_eq!(h.vregs.get(4, 1, 16), 0);
    h.regs.set(10, 0x00ff);
    exec(&mut h, encode_v(0x01, 1, 8, 10, OPIVX, 4)).unwrap();
    assert_eq!(h.vregs.get(4, 0, 16), 0x1200);

    // Unary Zvbb/Zvkb ops on VXUNARY0 (funct6=0x12, OPMVV)
    exec(&mut h, encode_v(0x12, 1, 8, 8, OPMVV, 4)).unwrap(); // vbrev8.v
    assert_eq!(h.vregs.get(4, 0, 16), 0x482c);
    exec(&mut h, encode_v(0x12, 1, 8, 9, OPMVV, 4)).unwrap(); // vrev8.v
    assert_eq!(h.vregs.get(4, 0, 16), 0x3412);
    exec(&mut h, encode_v(0x12, 1, 8, 10, OPMVV, 4)).unwrap(); // vbrev.v
    assert_eq!(h.vregs.get(4, 0, 16), 0x2c48);
    exec(&mut h, encode_v(0x12, 1, 8, 12, OPMVV, 4)).unwrap(); // vclz.v
    assert_eq!(h.vregs.get(4, 0, 16), 3);
    assert_eq!(h.vregs.get(4, 1, 16), 16);
    exec(&mut h, encode_v(0x12, 1, 8, 13, OPMVV, 4)).unwrap(); // vctz.v
    assert_eq!(h.vregs.get(4, 0, 16), 2);
    assert_eq!(h.vregs.get(4, 1, 16), 16);
    exec(&mut h, encode_v(0x12, 1, 8, 14, OPMVV, 4)).unwrap(); // vcpop.v
    assert_eq!(h.vregs.get(4, 0, 16), 5);
    assert_eq!(h.vregs.get(4, 1, 16), 0);
    illegal(&mut h, encode_v(0x12, 1, 8, 11, OPMVV, 4)); // reserved sub=11

    // vror.vv / vror.vx / vror.vi (including 6-bit immediate bit 26) & vrol.vv / vrol.vx
    setvl(&mut h, 2, 0x18); // SEW=64, LMUL=1
    let val = 0x0123_4567_89ab_cdefu64;
    h.vregs.set(8, 0, 64, val);
    h.vregs.set(12, 0, 64, 36);
    exec(&mut h, encode_v(0x14, 1, 8, 12, OPIVV, 4)).unwrap(); // vror.vv
    assert_eq!(h.vregs.get(4, 0, 64), val.rotate_right(36));
    exec(&mut h, encode_v(0x15, 1, 8, 12, OPIVV, 4)).unwrap(); // vrol.vv
    assert_eq!(h.vregs.get(4, 0, 64), val.rotate_left(36));
    // vror.vi with uimm = 32 + 4 = 36 (funct6 = 0x15, rs1 = 4)
    exec(&mut h, encode_v(0x15, 1, 8, 4, OPIVI, 4)).unwrap();
    assert_eq!(h.vregs.get(4, 0, 64), val.rotate_right(36));
    // vror.vi with uimm = 4 (funct6 = 0x14, rs1 = 4)
    exec(&mut h, encode_v(0x14, 1, 8, 4, OPIVI, 4)).unwrap();
    assert_eq!(h.vregs.get(4, 0, 64), val.rotate_right(4));
    // vwsll is illegal at SEW=64 (2*SEW > ELEN)
    illegal(&mut h, encode_v(0x35, 1, 8, 4, OPIVI, 4));

    // vwsll.vv / vwsll.vx / vwsll.vi at SEW=16 -> EEW=32 (shift mod 32)
    setvl(&mut h, 2, 8);
    h.vregs.set(8, 0, 16, 0x8001);
    h.vregs.set(12, 0, 16, 16);
    exec(&mut h, encode_v(0x35, 1, 8, 12, OPIVV, 4)).unwrap();
    assert_eq!(h.vregs.get(4, 0, 32), 0x8001_0000);
    exec(&mut h, encode_v(0x35, 1, 8, 17, OPIVI, 4)).unwrap();
    assert_eq!(h.vregs.get(4, 0, 32), 0x0002_0000);
    h.regs.set(10, 31);
    exec(&mut h, encode_v(0x35, 1, 8, 10, OPIVX, 4)).unwrap();
    assert_eq!(h.vregs.get(4, 0, 32), 0x8000_0000);
}

#[test]
fn zvfhmin_fp16_fp32_conversions_and_zvfh_gating() {
    let mut h = hart();
    h.csrs
        .write(MSTATUS, MSTATUS_VS_INITIAL | MSTATUS_FS_INITIAL)
        .unwrap();
    setvl(&mut h, 4, 8); // SEW=16, LMUL=1

    // vfwcvt.f.f.v (f16 -> f32): 1.5, -0.0, min subnormal (2^-24), sNaN
    for (i, half) in [0x3e00u64, 0x8000, 0x0001, 0x7c01].into_iter().enumerate() {
        h.vregs.set(8, i, 16, half);
    }
    exec(&mut h, encode_v(0x12, 1, 8, 12, OPFVV, 4)).unwrap(); // vfwcvt.f.f.v v4, v8
    assert_eq!(h.vregs.get(4, 0, 32), 1.5f32.to_bits() as u64);
    assert_eq!(h.vregs.get(4, 1, 32), (-0.0f32).to_bits() as u64);
    assert_eq!(h.vregs.get(4, 2, 32), (2.0f32.powi(-24)).to_bits() as u64);
    assert_eq!(h.vregs.get(4, 3, 32), CANONICAL_NAN as u64);
    assert_eq!(h.csrs.read(FFLAGS).unwrap(), FFLAGS_NV);

    // vfncvt.f.f.w (f32 -> f16): 1.5, 65504.0, 100000.0 (overflow), -0.0
    h.csrs.write(FFLAGS, 0).unwrap();
    for (i, single) in [1.5f32, 65504.0, 100000.0, -0.0].into_iter().enumerate() {
        h.vregs.set(8, i, 32, single.to_bits() as u64);
    }
    exec(&mut h, encode_v(0x12, 1, 8, 20, OPFVV, 4)).unwrap(); // vfncvt.f.f.w v4, v8
    assert_eq!(h.vregs.get(4, 0, 16), 0x3e00);
    assert_eq!(h.vregs.get(4, 1, 16), 0x7bff);
    assert_eq!(h.vregs.get(4, 2, 16), 0x7c00);
    assert_eq!(h.vregs.get(4, 3, 16), 0x8000);
    assert_eq!(h.csrs.read(FFLAGS).unwrap(), FFLAGS_OF | FFLAGS_NX);

    // Full Zvfh-only instructions at SEW=16 remain illegal under Zvfhmin.
    illegal(&mut h, encode_v(0x00, 1, 8, 12, OPFVV, 4)); // vfadd.vv
    illegal(&mut h, encode_v(0x12, 1, 8, 21, OPFVV, 4)); // vfncvt.rod.f.f.w
    illegal(&mut h, encode_v(0x10, 1, 8, 0, OPFVV, 4)); // vfmv.f.s
}

// Every instruction Zvkt lists, except the Zvbc ones we do not implement. No
// arch test covers Zvkt, so this is the only check behind the claim.
#[test]
fn zvkt_data_independent_cycle_latency() {
    // The forms each funct6 has, and vm=0 where v0 is a data operand.
    const VXI: &[u32] = &[OPIVV, OPIVX, OPIVI];
    const VX: &[u32] = &[OPIVV, OPIVX];
    const XI: &[u32] = &[OPIVX, OPIVI];
    const MVX: &[u32] = &[OPMVV, OPMVX];
    let binary: &[(&[u32], &[u32])] = &[
        // vadd, vand, vor, vxor, vrgather, vmseq, vmsne, vmsleu, vmsle, vror,
        // vsll, vsrl, vsra, vnsrl, vnsra, vwsll
        (
            &[
                0x00, 0x09, 0x0a, 0x0b, 0x0c, 0x18, 0x19, 0x1c, 0x1d, 0x14, 0x25, 0x28, 0x29, 0x2c,
                0x2d, 0x35,
            ],
            VXI,
        ),
        // vandn, vsub, vrol, vmsltu, vmslt
        (&[0x01, 0x02, 0x15, 0x1a, 0x1b], VX),
        // vrsub, vslideup, vslidedown, vmsgtu, vmsgt
        (&[0x03, 0x0e, 0x0f, 0x1e, 0x1f], XI),
        (&[0x0e], &[OPIVV]), // vrgatherei16
        // vmulhu, vmul, vmulhsu, vmulh, vmadd, vnmsub, vmacc, vnmsac, vwaddu,
        // vwadd, vwsubu, vwsub (.v and .w), vwmulu, vwmulsu, vwmul, vwmaccu,
        // vwmacc, vwmaccsu
        (
            &[
                0x24, 0x25, 0x26, 0x27, 0x29, 0x2b, 0x2d, 0x2f, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35,
                0x36, 0x37, 0x38, 0x3a, 0x3b, 0x3c, 0x3d, 0x3f,
            ],
            MVX,
        ),
        (&[0x3e], &[OPMVX]),              // vwmaccus
        (&[0x0e, 0x0f], &[OPMVX, OPFVF]), // vslide1up/down, vfslide1up/down
    ];
    let mut insns = Vec::new();
    for &(ops, forms) in binary {
        for &op in ops {
            for &form in forms {
                for vm in [0, 1] {
                    insns.push(encode_v(op, vm, 8, 12, form, 4));
                }
            }
        }
    }
    for (op, forms) in [
        (0x10, VXI),
        (0x11, VXI),
        (0x12, VX),
        (0x13, VX),
        (0x17, VXI),
    ] {
        for &form in forms {
            insns.push(encode_v(op, 0, 8, 12, form, 4)); // v[m]adc, v[m]sbc, vmerge
        }
    }
    for &form in VXI {
        insns.push(encode_v(0x11, 1, 8, 12, form, 4)); // vmadc without carry-in
        insns.push(encode_v(0x17, 1, 0, 12, form, 4)); // vmv.v
    }
    for &form in VX {
        insns.push(encode_v(0x13, 1, 8, 12, form, 4)); // vmsbc without borrow-in
    }
    insns.push(encode_v(0x10, 1, 0, 12, OPMVX, 4)); // vmv.s.x
    for n in [1, 2, 4, 8] {
        insns.push(encode_v(0x27, 1, 8, n - 1, OPIVI, 16)); // vmv<n>r.v
    }
    for op in 0x18..=0x1f {
        insns.push(encode_v(op, 1, 8, 12, OPMVV, 4)); // mask logical
    }
    // vzext/vsext.vf8/.vf4/.vf2, vbrev8, vrev8, vbrev, vclz, vctz, vcpop
    for sub in [2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 13, 14] {
        for vm in [0, 1] {
            insns.push(encode_v(0x12, vm, 8, sub, OPMVV, 4));
        }
    }

    const COUNTERS: [u16; 5] = [MCYCLE, MINSTRET, TIME, MHPMCOUNTER3, MHPMCOUNTER3 + 1];
    let samples: &[(u64, u64)] = &[
        (0, 0),
        (1, 0),
        (0, 1),
        (u64::MAX, u64::MAX),
        (0x8000_0000_0000_0000, 0x7fff_ffff_ffff_ffff),
        (0x5555_5555_5555_5555, 0xaaaa_aaaa_aaaa_aaaa),
    ];
    for insn in insns {
        // vf8 needs SEW=64, which leaves no room for the widening forms.
        let vf8 = insn >> 26 == 0x12 && matches!((insn >> 15) & 31, 2 | 3);
        for &(a, b) in samples {
            let mut h = hart();
            h.csrs
                .write(MSTATUS, MSTATUS_VS_INITIAL | MSTATUS_FS_INITIAL)
                .unwrap();
            h.csrs.write(MHPMEVENT3, HPM_CYCLES).unwrap();
            h.csrs.write(MHPMEVENT3 + 1, HPM_INSTRET).unwrap();
            // vl=3 of VLMAX=8 (4 for vf8), so tail elements vary as well.
            assert_eq!(setvl(&mut h, 3, if vf8 { 0x18 } else { 0x10 }), 3);
            for i in 0..VLEN / 64 {
                h.vregs.set(0, i, 64, a ^ b);
                for reg in 4..32 {
                    let value = if (12..16).contains(&reg) { b } else { a };
                    h.vregs.set(reg, i, 64, value);
                }
            }
            h.regs.set(12, b);
            h.fregs.set(12, b);
            h.bus.write(0, 4, insn as u64, Access::Store).unwrap();
            h.pc = 0;
            let before = COUNTERS.map(|c| h.csrs.regs[c as usize]);
            h.step();
            assert!(!h.trapped, "insn={insn:#x} unexpectedly trapped");
            for (csr, old) in COUNTERS.into_iter().zip(before) {
                assert_eq!(
                    h.csrs.regs[csr as usize] - old,
                    1,
                    "insn={insn:#x} moved CSR {csr:#x} by a data-dependent amount for ({a:#x}, {b:#x})"
                );
            }
        }
    }
}
