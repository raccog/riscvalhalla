// The vector unit: V (VLEN 128, ELEN 64), with Zvfhmin, Zvbb and Zvkb, as
// src/vector.cpp has it. That model takes sail's choices where the spec
// leaves one, and so does this: tail and inactive elements are left
// undisturbed whatever vta and vma say, a reserved vtype sets vill, a
// nonzero vstart makes any arithmetic instruction illegal, and fault-only-
// first traps only at element 0.
//
// It runs from MEM (rtl/core.sv's M_VEC), when the vector instruction is
// the oldest in the pipeline, as one step that may take hundreds of cycles.
// Everything it decides -- legality included -- it decides there, from the
// CSRs as they stand, so nothing younger ever depends on vector state and a
// vset needs no flush.
//
// One element at a time, in order: read the element's operands (a cycle),
// then compute and write its result (another), or hand an operation to the
// multiplier/divider or the FPU that EX owns the rest of the time, or hand
// an access to MEM's translate/PMP/bus sequence. In order is also what makes
// it right where a destination may overlap a source: each place the spec
// allows an overlap (a widening op's destination over its source's top, a
// narrowing op's over its source's bottom, a mask result over anything)
// never has an element read what an earlier element wrote, so element
// order gives what reading every source first would.
//
// The register file (rtl/vregfile.sv) has three read ports: A reads vs2's
// side (an operand, an index, a mask bit), B vs1's, C vd's (the old value a
// multiply-add or a store needs).

module vpu
    import core_pkg::*;
(
    input  logic         clk,
    input  logic         rst,
    input  logic         kill,          // MEM traps the instruction (at an element's access)

    // The instruction, for one cycle as MEM starts it, with its operands
    // (x[rs1], x[rs2], f[rs1]).
    input  logic         start,
    input  logic [31:0]  insn,
    input  logic [63:0]  xs1,
    input  logic [63:0]  xs2,
    input  logic [63:0]  fs1,

    // The CSRs it reads. They cannot change while it runs.
    input  logic [6:0]   vstart,
    input  logic [7:0]   vl,
    input  logic         vill,
    input  logic [7:0]   vtype,         // vma, vta, vsew, vlmul
    input  logic [1:0]   vxrm,
    input  logic [2:0]   frm,
    input  logic         fs_off,
    input  logic         vs_off,

    // The end: for one cycle, when MEM retires the step. An illegal
    // instruction traps; anything else retires with what follows.
    output logic         done,
    output logic         ill,
    output logic         wx,
    output logic [63:0]  xval,
    output logic         wf,
    output logic [63:0]  fval,
    output logic         set_vl,        // vl (a vset's, or fault-only-first's cut)
    output logic [7:0]   new_vl,
    output logic         set_vtype,     // a vset's vtype
    output logic         new_vill,
    output logic [7:0]   new_vtype,
    output logic         sat,           // vxsat is to be set
    output logic         fp_used,       // an FP instruction: fflags takes `fflags`
    output logic [4:0]   fflags,

    // An element access: MEM takes `mreq` (one cycle) and runs it, then
    // pulses mdone with a load's bytes. If it faults, `mcut` says whether
    // that ends the instruction (fault-only-first past element 0: msoft
    // comes back, and the step retires with vl cut to `elem`) or traps it,
    // with vstart = `elem`.
    output logic         mreq,
    output logic [63:0]  maddr,
    output logic [3:0]   msize,
    output logic [63:0]  mwdata,
    input  logic         mdone,
    input  logic [63:0]  mrdata,
    input  logic         msoft,
    output logic [6:0]   elem,
    output logic         mcut,
    // A burst (below) offers its doublewords while mreq is high: MEM takes
    // one when mack is, and answers them in order: mdone (a load's bytes;
    // a store that went the slow way), mpass (a store that went the fast
    // way, onto the bus), or mretry, for one it would not make as one
    // access (a fault, a device, a page crossing). msame: on the page of
    // the last one offered. mbusy: MEM still holds some.
    output logic         mword,
    output logic         msame,
    input  logic         mack,
    input  logic         mpass,
    input  logic         mretry,
    input  logic         mbusy,
    output logic         ff,            // fault-only-first: an element's start does not mark VS
    output logic         wrote,         // ... but a register written before its trap does

    // EX's multiplier/divider and FPU. units_free: EX has nothing in
    // flight in either, and starts nothing while a vector step is in MEM.
    // md_own holds the multiplier's operand mux from start to done (its
    // stages read them every cycle); the FPU latches its own at start.
    input  logic         units_free,
    output logic         md_start,
    output logic         md_own,
    output md_op_t       md_op,
    output logic [63:0]  md_a,
    output logic [63:0]  md_b,
    input  logic         md_done,
    input  logic [63:0]  md_result,
    output logic         fp_start,
    output fpu_op_t      fp_op,
    output logic [1:0]   fp_fmt,
    output logic [1:0]   fp_sfmt,
    output logic [2:0]   fp_rm,
    output logic [2:0]   fp_f3,
    output logic [1:0]   fp_neg,
    output logic [1:0]   fp_ity,
    output logic [63:0]  fp_a,
    output logic [63:0]  fp_b,
    output logic [63:0]  fp_c,
    input  logic         fp_done,
    input  logic [63:0]  fp_result,
    input  logic [4:0]   fp_flags,

    input  logic [4:0]   dbg_addr,
    output logic [127:0] dbg_data
);

    // ------------------------------------------------------------------
    // Encodings
    // ------------------------------------------------------------------
    localparam logic [2:0] OPIVV = 3'b000, OPFVV = 3'b001, OPMVV = 3'b010, OPIVI = 3'b011,
                           OPFVF = 3'b101, OPMVX = 3'b110, OPCFG = 3'b111;
    localparam logic [1:0] VXRM_RNU = 2'd0, VXRM_RNE = 2'd1, VXRM_RDN = 2'd2;
    localparam logic [2:0] RTZ = 3'd1, RDN = 3'd2, RUP = 3'd3;
    localparam logic [4:0] NV = 5'b10000, DZ = 5'b01000, OF = 5'b00100, NX = 5'b00001;

    // What an instruction is, for how its elements run.
    typedef enum logic [3:0] {
        VK_VSET,    // all done at decode
        VK_MEM,     // loads and stores, an element (and field) at a time through MEM
        VK_EW,      // element-wise, computed here
        VK_MD,      // element-wise through the multiplier/divider
        VK_FP,      // element-wise through the FPU (or computed here)
        VK_RED,     // an integer reduction into vd[0]
        VK_FRED,    // an FP reduction into vd[0]
        VK_CNT,     // vcpop.m, vfirst.m: a count into x[rd]
        VK_MV0      // vmv.x.s, vfmv.f.s: element 0 into x[rd] or f[rd]
    } vk_t;

    // Where A (vs2's side) reads an element: element i, or a slide's or
    // gather's other element.
    typedef enum logic [2:0] { AM_I, AM_UP, AM_DOWN, AM_UP1, AM_DOWN1, AM_GATHER } am_t;
    // Where a result is written: element i, the next compressed slot, or 0.
    typedef enum logic [1:0] { WI_I, WI_OUT, WI_ZERO } wi_t;

    typedef enum logic [3:0] {
        V_IDLE, V_DEC, V_INIT, V_NEXT, V_GA, V_RD, V_EX, V_UNIT, V_MREQ, V_MWAIT, V_LDW, V_END, V_DONE, V_BURST, V_SW
    } vst_t;

    // ------------------------------------------------------------------
    // Helpers (pure: everything they look at comes in as an argument)
    // ------------------------------------------------------------------
    /* verilator lint_off UNUSEDSIGNAL */
    // An element of 8 << bp bits.
    function automatic logic [63:0] emask(logic [1:0] bp);
        case (bp)
            2'd0:    return 64'hFF;
            2'd1:    return 64'hFFFF;
            2'd2:    return 64'hFFFF_FFFF;
            default: return '1;
        endcase
    endfunction
    function automatic logic [63:0] sx(logic [63:0] v, logic [1:0] bp);
        case (bp)
            2'd0:    return {{56{v[7]}}, v[7:0]};
            2'd1:    return {{48{v[15]}}, v[15:0]};
            2'd2:    return {{32{v[31]}}, v[31:0]};
            default: return v;
        endcase
    endfunction
    // Where element idx of the group at reg lives: {word, byte within it}.
    // Byte offset idx << bp, so register reg + offset / 16.
    function automatic logic [8:0] eloc(logic [4:0] r, logic [7:0] idx, logic [1:0] bp);
        logic [10:0] off;
        logic [4:0]  rr;
        off = {3'b0, idx} << bp;
        rr  = r + off[8:4];
        return {rr, off[3], off[2:0]};
    endfunction
    // Mask bit idx of register r: {word, bit}.
    function automatic logic [11:0] mloc(logic [4:0] r, logic [7:0] idx);
        return {r, idx[6], idx[5:0]};
    endfunction

    // Register groups: 2^e registers (a fraction takes one).
    function automatic logic [3:0] gregs(logic signed [3:0] e);
        return e > 0 ? 4'd1 << e : 4'd1;
    endfunction
    function automatic logic aligned(logic [4:0] r, logic signed [3:0] e);
        return ({1'b0, r} & ({2'b0, gregs(e)} - 6'd1)) == '0;
    endfunction
    function automatic logic emul_ok(logic signed [3:0] e);
        return e >= -4'sd3 && e <= 4'sd3;
    endfunction
    // sail's valid_reg_overlap: a widening destination may overlap its
    // narrower source only in its highest part (and only when that
    // source's EMUL is at least 1), a narrowing one its wider source only
    // in the lowest.
    function automatic logic reg_overlap_ok(logic [4:0] rs, logic [4:0] rd, logic signed [3:0] ers,
                                            logic signed [3:0] erd);
        logic [5:0] s0, s1, d0, d1;
        s0 = {1'b0, rs};
        d0 = {1'b0, rd};
        s1 = s0 + {2'b0, gregs(ers)};
        d1 = d0 + {2'b0, gregs(erd)};
        if (!aligned(rs, ers) || !aligned(rd, erd)) return 1'b0;
        if (ers < erd) return s1 <= d0 || s0 >= d1 || (s1 == d1 && ers >= 0);
        if (ers > erd) return d0 <= s0 || d0 >= s1;
        return 1'b1;
    endfunction
    // sail's valid_disjoint_reg_groups (the destination as `fields` groups).
    // gregs(e) is always a power of two (1, 2, 4, 8), so multiplying by it
    // is a 2-bit shift rather than a multiplier.
    function automatic logic [1:0] gshift(logic signed [3:0] e);
        return e > 0 ? e[1:0] : 2'd0;
    endfunction
    function automatic logic disjoint(logic [4:0] rs, logic [4:0] rd, logic signed [3:0] ers,
                                      logic signed [3:0] erd, logic [3:0] fields);
        logic [6:0] s1, d1;
        s1 = {2'b0, rs} + {3'b0, gregs(ers)};
        d1 = {2'b0, rd} + ({3'b0, fields} << gshift(erd));
        if (!aligned(rs, ers) || !aligned(rd, erd)) return 1'b0;
        return s1 <= {2'b0, rd} || d1 <= {2'b0, rs};
    endfunction
    // sail's valid_src_overlap: sources of different EEW may not overlap.
    function automatic logic src_overlap_ok(logic [4:0] r1, logic [2:0] eew1, logic signed [3:0] e1,
                                            logic [4:0] r2, logic [2:0] eew2, logic signed [3:0] e2);
        logic [5:0] a1, b1;
        a1 = {1'b0, r1} + {2'b0, gregs(e1)};
        b1 = {1'b0, r2} + {2'b0, gregs(e2)};
        if (!aligned(r1, e1) || !aligned(r2, e2)) return 1'b0;
        if (eew1 == eew2) return 1'b1;
        return a1 <= {1'b0, r2} || b1 <= {1'b0, r1};
    endfunction
    // A mask result (one register) over a source group of EMUL e: only
    // its lowest register, or none of it (Spike's VI_CHECK_MSS). Writing in
    // place, element by element, the core would otherwise overwrite a
    // source element before reading it.
    function automatic logic mask_dst_ok(logic [4:0] rs, logic [4:0] rd, logic signed [3:0] e);
        return rd == rs || rd < rs || {1'b0, rd} >= {1'b0, rs} + {2'b0, gregs(e)};
    endfunction
    // A segment of `fields` groups must fit in eight registers and end by v31.
    function automatic logic segment_ok(logic [4:0] r, logic [3:0] fields, logic signed [3:0] e);
        logic [7:0] n;
        n = {4'b0, fields} << gshift(e);
        if (e > 0 && n > 8'd8) return 1'b0;
        return {3'b0, r} + n <= 8'd32;
    endfunction

    // The fixed-point rounding increment for a value shifted right, from
    // the lowest bit kept, the highest dropped and whether any lower one
    // was set: RNU rounds half up, RNE half to even, RDN truncates, ROD
    // jams a 1 into the lowest bit kept.
    function automatic logic rnd_inc(logic [1:0] rm, logic kept0, logic half, logic rest);
        case (rm)
            VXRM_RNU: return half;
            VXRM_RNE: return half && (rest || kept0);
            VXRM_RDN: return 1'b0;
            default:  return !kept0 && (half || rest);
        endcase
    endfunction

    // Counts, as rtl/alu.sv makes them: trees, not chains.
    function automatic logic [6:0] clz64(logic [63:0] v);
        logic [5:0] c [64];
        logic       z [64];
        for (int k = 0; k < 64; k++) begin
            z[k] = !v[63 - k];
            c[k] = '0;
        end
        for (int w = 1; w < 64; w = w * 2)
            for (int k = 0; k < 64; k = k + 2 * w) begin
                c[k] = z[k] ? c[k + w] | 6'(w) : c[k];
                z[k] = z[k] && z[k + w];
            end
        return z[0] ? 7'd64 : {1'b0, c[0]};
    endfunction
    function automatic logic [63:0] rev64(logic [63:0] v);
        logic [63:0] r;
        for (int k = 0; k < 64; k++) r[k] = v[63 - k];
        return r;
    endfunction
    function automatic logic [6:0] cpop64(logic [63:0] v);
        logic [6:0] n [64];
        for (int k = 0; k < 64; k++) n[k] = {6'b0, v[k]};
        for (int w = 1; w < 64; w = w * 2)
            for (int k = 0; k < 64; k = k + 2 * w)
                n[k] = n[k] + n[k + w];
        return n[0];
    endfunction
    function automatic logic [63:0] brev8(logic [63:0] v);
        logic [63:0] r;
        for (int k = 0; k < 8; k++)
            for (int b = 0; b < 8; b++) r[8 * k + b] = v[8 * k + 7 - b];
        return r;
    endfunction
    function automatic logic [63:0] bswap(logic [63:0] v);
        logic [63:0] r;
        for (int k = 0; k < 8; k++) r[8 * k +: 8] = v[8 * (7 - k) +: 8];
        return r;
    endfunction
    // An SEW-bit value repeated across 64 bits, so that rotating the 64
    // rotates every copy by the same amount (for vror and vrol).
    function automatic logic [63:0] rep(logic [63:0] v, logic [1:0] bp);
        case (bp)
            2'd0:    return {8{v[7:0]}};
            2'd1:    return {4{v[15:0]}};
            2'd2:    return {2{v[31:0]}};
            default: return v;
        endcase
    endfunction

    // FP values: NaN-boxing for the FPU, and the formats by element width.
    function automatic logic [1:0] fmt_of(logic [1:0] bp);
        return bp == 2'd3 ? FMT_D : bp == 2'd2 ? FMT_S : FMT_H;
    endfunction
    function automatic logic [63:0] box(logic [1:0] bp, logic [63:0] v);
        case (bp)
            2'd1:    return {48'hFFFF_FFFF_FFFF, v[15:0]};
            2'd2:    return {32'hFFFF_FFFF, v[31:0]};
            default: return v;
        endcase
    endfunction
    // f[rs1] at SEW: a single that is not a valid box is the canonical NaN.
    function automatic logic [63:0] unbox(logic [1:0] bp, logic [63:0] v);
        if (bp == 2'd3) return v;
        return v[63:32] == '1 ? {32'b0, v[31:0]} : 64'h7FC0_0000;
    endfunction

    // The estimate tables (vfrsqrt7, vfrec7), by the significand's top bits.
    function automatic logic [6:0] rsqrt7_tab(logic [6:0] k);
        case (k)
            7'd0: return 7'd52;   7'd1: return 7'd51;   7'd2: return 7'd50;   7'd3: return 7'd48;
            7'd4: return 7'd47;   7'd5: return 7'd46;   7'd6: return 7'd44;   7'd7: return 7'd43;
            7'd8: return 7'd42;   7'd9: return 7'd41;   7'd10: return 7'd40;  7'd11: return 7'd39;
            7'd12: return 7'd38;  7'd13: return 7'd36;  7'd14: return 7'd35;  7'd15: return 7'd34;
            7'd16: return 7'd33;  7'd17: return 7'd32;  7'd18: return 7'd31;  7'd19: return 7'd30;
            7'd20: return 7'd30;  7'd21: return 7'd29;  7'd22: return 7'd28;  7'd23: return 7'd27;
            7'd24: return 7'd26;  7'd25: return 7'd25;  7'd26: return 7'd24;  7'd27: return 7'd23;
            7'd28: return 7'd23;  7'd29: return 7'd22;  7'd30: return 7'd21;  7'd31: return 7'd20;
            7'd32: return 7'd19;  7'd33: return 7'd19;  7'd34: return 7'd18;  7'd35: return 7'd17;
            7'd36: return 7'd16;  7'd37: return 7'd16;  7'd38: return 7'd15;  7'd39: return 7'd14;
            7'd40: return 7'd14;  7'd41: return 7'd13;  7'd42: return 7'd12;  7'd43: return 7'd12;
            7'd44: return 7'd11;  7'd45: return 7'd10;  7'd46: return 7'd10;  7'd47: return 7'd9;
            7'd48: return 7'd9;   7'd49: return 7'd8;   7'd50: return 7'd7;   7'd51: return 7'd7;
            7'd52: return 7'd6;   7'd53: return 7'd6;   7'd54: return 7'd5;   7'd55: return 7'd4;
            7'd56: return 7'd4;   7'd57: return 7'd3;   7'd58: return 7'd3;   7'd59: return 7'd2;
            7'd60: return 7'd2;   7'd61: return 7'd1;   7'd62: return 7'd1;   7'd63: return 7'd0;
            7'd64: return 7'd127; 7'd65: return 7'd125; 7'd66: return 7'd123; 7'd67: return 7'd121;
            7'd68: return 7'd119; 7'd69: return 7'd118; 7'd70: return 7'd116; 7'd71: return 7'd114;
            7'd72: return 7'd113; 7'd73: return 7'd111; 7'd74: return 7'd109; 7'd75: return 7'd108;
            7'd76: return 7'd106; 7'd77: return 7'd105; 7'd78: return 7'd103; 7'd79: return 7'd102;
            7'd80: return 7'd100; 7'd81: return 7'd99;  7'd82: return 7'd97;  7'd83: return 7'd96;
            7'd84: return 7'd95;  7'd85: return 7'd93;  7'd86: return 7'd92;  7'd87: return 7'd91;
            7'd88: return 7'd90;  7'd89: return 7'd88;  7'd90: return 7'd87;  7'd91: return 7'd86;
            7'd92: return 7'd85;  7'd93: return 7'd84;  7'd94: return 7'd83;  7'd95: return 7'd82;
            7'd96: return 7'd80;  7'd97: return 7'd79;  7'd98: return 7'd78;  7'd99: return 7'd77;
            7'd100: return 7'd76; 7'd101: return 7'd75; 7'd102: return 7'd74; 7'd103: return 7'd73;
            7'd104: return 7'd72; 7'd105: return 7'd71; 7'd106: return 7'd70; 7'd107: return 7'd70;
            7'd108: return 7'd69; 7'd109: return 7'd68; 7'd110: return 7'd67; 7'd111: return 7'd66;
            7'd112: return 7'd65; 7'd113: return 7'd64; 7'd114: return 7'd63; 7'd115: return 7'd63;
            7'd116: return 7'd62; 7'd117: return 7'd61; 7'd118: return 7'd60; 7'd119: return 7'd59;
            7'd120: return 7'd59; 7'd121: return 7'd58; 7'd122: return 7'd57; 7'd123: return 7'd56;
            7'd124: return 7'd56; 7'd125: return 7'd55; 7'd126: return 7'd54; default: return 7'd53;
        endcase
    endfunction
    function automatic logic [6:0] recip7_tab(logic [6:0] k);
        case (k)
            7'd0: return 7'd127;  7'd1: return 7'd125;  7'd2: return 7'd123;  7'd3: return 7'd121;
            7'd4: return 7'd119;  7'd5: return 7'd117;  7'd6: return 7'd116;  7'd7: return 7'd114;
            7'd8: return 7'd112;  7'd9: return 7'd110;  7'd10: return 7'd109; 7'd11: return 7'd107;
            7'd12: return 7'd105; 7'd13: return 7'd104; 7'd14: return 7'd102; 7'd15: return 7'd100;
            7'd16: return 7'd99;  7'd17: return 7'd97;  7'd18: return 7'd96;  7'd19: return 7'd94;
            7'd20: return 7'd93;  7'd21: return 7'd91;  7'd22: return 7'd90;  7'd23: return 7'd88;
            7'd24: return 7'd87;  7'd25: return 7'd85;  7'd26: return 7'd84;  7'd27: return 7'd83;
            7'd28: return 7'd81;  7'd29: return 7'd80;  7'd30: return 7'd79;  7'd31: return 7'd77;
            7'd32: return 7'd76;  7'd33: return 7'd75;  7'd34: return 7'd74;  7'd35: return 7'd72;
            7'd36: return 7'd71;  7'd37: return 7'd70;  7'd38: return 7'd69;  7'd39: return 7'd68;
            7'd40: return 7'd66;  7'd41: return 7'd65;  7'd42: return 7'd64;  7'd43: return 7'd63;
            7'd44: return 7'd62;  7'd45: return 7'd61;  7'd46: return 7'd60;  7'd47: return 7'd59;
            7'd48: return 7'd58;  7'd49: return 7'd57;  7'd50: return 7'd56;  7'd51: return 7'd55;
            7'd52: return 7'd54;  7'd53: return 7'd53;  7'd54: return 7'd52;  7'd55: return 7'd51;
            7'd56: return 7'd50;  7'd57: return 7'd49;  7'd58: return 7'd48;  7'd59: return 7'd47;
            7'd60: return 7'd46;  7'd61: return 7'd45;  7'd62: return 7'd44;  7'd63: return 7'd43;
            7'd64: return 7'd42;  7'd65: return 7'd41;  7'd66: return 7'd40;  7'd67: return 7'd40;
            7'd68: return 7'd39;  7'd69: return 7'd38;  7'd70: return 7'd37;  7'd71: return 7'd36;
            7'd72: return 7'd35;  7'd73: return 7'd35;  7'd74: return 7'd34;  7'd75: return 7'd33;
            7'd76: return 7'd32;  7'd77: return 7'd31;  7'd78: return 7'd31;  7'd79: return 7'd30;
            7'd80: return 7'd29;  7'd81: return 7'd28;  7'd82: return 7'd28;  7'd83: return 7'd27;
            7'd84: return 7'd26;  7'd85: return 7'd25;  7'd86: return 7'd25;  7'd87: return 7'd24;
            7'd88: return 7'd23;  7'd89: return 7'd23;  7'd90: return 7'd22;  7'd91: return 7'd21;
            7'd92: return 7'd21;  7'd93: return 7'd20;  7'd94: return 7'd19;  7'd95: return 7'd19;
            7'd96: return 7'd18;  7'd97: return 7'd17;  7'd98: return 7'd17;  7'd99: return 7'd16;
            7'd100: return 7'd15; 7'd101: return 7'd15; 7'd102: return 7'd14; 7'd103: return 7'd14;
            7'd104: return 7'd13; 7'd105: return 7'd12; 7'd106: return 7'd12; 7'd107: return 7'd11;
            7'd108: return 7'd11; 7'd109: return 7'd10; 7'd110: return 7'd9;  7'd111: return 7'd9;
            7'd112: return 7'd8;  7'd113: return 7'd8;  7'd114: return 7'd7;  7'd115: return 7'd7;
            7'd116: return 7'd6;  7'd117: return 7'd5;  7'd118: return 7'd5;  7'd119: return 7'd4;
            7'd120: return 7'd4;  7'd121: return 7'd3;  7'd122: return 7'd3;  7'd123: return 7'd2;
            7'd124: return 7'd2;  7'd125: return 7'd1;  7'd126: return 7'd1;  default: return 7'd0;
        endcase
    endfunction

    // vfrsqrt7 and vfrec7 of a single (d = 0) or double: {flags, result}.
    // Keeps its own local 52-bit subnormal normalizer (only the top 7 bits
    // of the normalized significand index the table), off the shared VPU
    // clz/shifter path.
    function automatic logic [68:0] estimate(logic recip, logic d, logic [2:0] rm, logic [63:0] v);
        logic        s, e_max, e_zero, s_max, snan, qnan, zero, inf;
        logic [10:0] e;
        logic [51:0] f;
        logic [58:0] f_ext;
        logic [6:0]  lz, fn7;
        logic [5:0]  fidx;
        logic signed [12:0] en, oe;
        logic [6:0]  t;
        logic [51:0] os;
        logic [63:0] r, cnan;
        logic [4:0]  fl;
        s      = d ? v[63] : v[31];
        e      = d ? v[62:52] : {3'b0, v[30:23]};
        f      = d ? v[51:0] : {v[22:0], 29'b0};       // left-aligned in 52 bits
        e_max  = d ? e == 11'h7FF : e[7:0] == 8'hFF;
        e_zero = e == '0;
        s_max  = f == '0;
        inf    = e_max && s_max;
        qnan   = e_max && !s_max && f[51];
        snan   = e_max && !s_max && !f[51];
        zero   = e_zero && s_max;
        cnan   = d ? 64'h7FF8_0000_0000_0000 : 64'h7FC0_0000;
        lz     = clz64({f, 12'b0});
        f_ext  = {f, 7'b0};
        fidx   = lz > 7'd51 ? 6'd0 : 6'(7'd51 - lz);
        if (e_zero) begin
            en  = -$signed({6'b0, lz});
            fn7 = f_ext[fidx +: 7];
        end else begin
            en  = $signed({2'b0, e});
            fn7 = f[51:45];
        end
        fl = '0;
        r  = '0;
        if (!recip) begin
            if ((s && !zero && !qnan) || snan) begin
                fl = NV;
                r  = cnan;
            end else if (qnan) begin
                r = cnan;
            end else if (zero) begin
                fl = DZ;
                r  = d ? {s, 11'h7FF, 52'b0} : {32'b0, s, 8'hFF, 23'b0};
            end else if (inf) begin
                r = '0;
            end else begin
                t  = rsqrt7_tab({en[0], fn7[6:1]});
                // (3 * bias - 1 - e) / 2, never negative
                oe = ((d ? 13'sd3068 : 13'sd380) - en) >>> 1;
                r  = d ? {1'b0, oe[10:0], t, 45'b0} : {32'b0, 1'b0, oe[7:0], t, 16'b0};
            end
        end else begin
            if (inf) begin
                r = d ? {s, 63'b0} : {32'b0, s, 31'b0};
            end else if (zero) begin
                fl = DZ;
                r  = d ? {s, 11'h7FF, 52'b0} : {32'b0, s, 8'hFF, 23'b0};
            end else if (snan) begin
                fl = NV;
                r  = cnan;
            end else if (qnan) begin
                r = cnan;
            end else if (e_zero && lz > 7'd1) begin
                // So small that the reciprocal overflows: rounded by rm.
                fl = NX | OF;
                if (rm == RTZ || (rm == RDN && !s) || (rm == RUP && s))
                    r = d ? {s, 11'h7FE, {52{1'b1}}} : {32'b0, s, 8'hFE, {23{1'b1}}};
                else
                    r = d ? {s, 11'h7FF, 52'b0} : {32'b0, s, 8'hFF, 23'b0};
            end else begin
                t  = recip7_tab(fn7);
                // 2 * bias - 1 - e, as the exponent field wraps
                oe = (d ? 13'sd2045 : 13'sd253) - en;
                os = {t, 45'b0};
                if (d ? oe[10:0] == '0 : oe[7:0] == '0) begin
                    os = {1'b1, t, 44'b0};
                end else if (d ? oe[10:0] == '1 : oe[7:0] == '1) begin
                    oe = '0;
                    os = {2'b01, t, 43'b0};
                end
                r = d ? {s, oe[10:0], os} : {32'b0, s, oe[7:0], os[51:29]};
            end
        end
        return {fl, r};
    endfunction

    /* verilator lint_on UNUSEDSIGNAL */

    // ------------------------------------------------------------------
    // The instruction and the state it started with
    // ------------------------------------------------------------------
    vst_t        st;
    /* verilator lint_off UNUSEDSIGNAL */     // vtype's vta and vma: undisturbed is always right
    logic [31:0] ins;
    logic [63:0] x1, x2, f1;
    logic [6:0]  vstart_q;
    logic [7:0]  vl_q;
    logic        vill_q;
    logic [7:0]  vtype_q;
    /* verilator lint_on UNUSEDSIGNAL */
    logic [1:0]  vxrm_q;
    logic [2:0]  frm_q;
    logic        fs_off_q, vs_off_q;

    wire [5:0] f6  = ins[31:26];
    wire       vm  = ins[25];
    wire [4:0] rs2 = ins[24:20];
    wire [4:0] rs1 = ins[19:15];
    wire [2:0] f3  = ins[14:12];
    wire [4:0] rd  = ins[11:7];
    wire       opv = ins[6:0] == OP_V;
    wire       mk  = !vm;
    wire       vv  = f3 == OPIVV || f3 == OPMVV || f3 == OPFVV;
    wire       vi  = f3 == OPIVI;
    wire       opm = f3 == OPMVV || f3 == OPMVX;
    wire       opf = f3 == OPFVV || f3 == OPFVF;

    // vtype, decoded: SEW as bytes' log2, LMUL's log2, VLMAX.
    wire [1:0]        sewb = vtype_q[4:3];
    wire signed [3:0] lm   = {vtype_q[2], vtype_q[2:0]};
    wire signed [3:0] vlp  = lm + 4'sd4 - $signed({2'b0, sewb});
    wire [7:0]        vlmax = vlp[3] ? 8'd0 : 8'd1 << vlp[2:0];
    wire [6:0]        sewbits = 7'd8 << sewb;

    // ------------------------------------------------------------------
    // Decode: legality, and how the elements run
    // ------------------------------------------------------------------
    // The configuration decode works out, held while the elements run.
    typedef struct packed {
        vk_t         kind;
        logic [1:0]  abp, bbp, dbp, wbp;    // element widths (bytes' log2) of A, B, D and the result
        logic        bvec;                  // B is vs1's element, not the scalar
        logic        wbit;                  // the result is a mask bit
        am_t         am;
        wi_t         wi;
        logic        act;                   // v0 masks elements off
        logic [7:0]  first;                 // the elements run from here ...
        logic [7:0]  last;                  // ... to before here
        logic [63:0] scalar;                // x[rs1], the immediate, or f[rs1] at SEW
        // Memory
        logic        store, indexed, ffirst, strided;
        logic [3:0]  fields;
        logic [3:0]  fregs;                 // registers from one field's group to the next
        logic [63:0] seg;                   // bytes from one element to the next (unit, strided)
        logic [3:0]  fstep;                 // bytes from one field to the next
        logic        burst;                 // unit-stride, one field: a doubleword at a time (below)
        sw_op_t      sw;                    // the word path's op (rtl/vsimd.sv), or SW_NONE
        logic        ssa, ssb;              // ... a multiply's vs2 and vs1 signed
    } cfg_t;
    /* verilator lint_off UNUSEDSIGNAL */
    cfg_t        dc, cfg;
    /* verilator lint_on UNUSEDSIGNAL */
    logic        d_ill;
    logic        d_vbad;                    // vset: the vtype asked for is refused
    logic [7:0]  d_vl;
    logic [7:0]  d_vtype;

    always_comb begin
        // ----- common checks (sail's illegal_normal and its relatives)
        logic sv, dbad, single, single_u;
        logic uimm, ror6;
        logic [63:0] scal;
        logic [1:0]  eewb;
        logic signed [3:0] emul;
        logic [3:0]  nf;
        logic [2:0]  mop;
        logic [4:0]  lumop;
        logic [7:0]  evl;
        logic signed [3:0] w2;
        // vset
        logic [63:0] nx;
        logic [63:0] avl;
        logic        keep;
        logic signed [3:0] nlm;
        logic [1:0]  nsb;
        logic signed [3:0] nvlp;
        logic [7:0]  nvlmax;
        logic        arith;
        logic [2:0]  cop;
        logic [1:0]  fp_;

        sv       = vstart_q != '0;
        dbad     = mk && rd == 5'd0;
        single   = sv || dbad || !aligned(rd, lm) || !aligned(rs2, lm) || (mk && rs2 == 5'd0)
                || (vv && (!aligned(rs1, lm) || (mk && rs1 == 5'd0)));
        single_u = sv || dbad || !aligned(rd, lm) || !aligned(rs2, lm) || (mk && rs2 == 5'd0);
        // The immediate is sign-extended but where it is a count or an
        // index (shifts, slides, gathers, vwsll); vror.vi takes a sixth
        // bit from funct6.
        uimm = vi && (f6 == 6'b100101 || f6[5:3] == 3'b101 || f6 == 6'b001100 || f6 == 6'b001110
                      || f6 == 6'b001111 || f6 == 6'b110101);
        ror6 = vi && f6[5:1] == 5'b01010;
        scal = ror6 ? {58'b0, f6[0], rs1} : vi ? (uimm ? {59'b0, rs1} : {{59{rs1[4]}}, rs1})
             : opf ? unbox(sewb, f1) : x1;

        dc        = '0;
        dc.kind   = VK_EW;
        dc.abp    = sewb;
        dc.bbp    = sewb;
        dc.dbp    = sewb;
        dc.wbp    = sewb;
        dc.bvec   = vv;
        dc.am     = AM_I;
        dc.wi     = WI_I;
        dc.act    = mk;
        dc.first  = '0;
        dc.last   = vl_q;
        dc.scalar = scal;
        dc.fields = 4'd1;
        dc.fregs  = 4'd1;
        dc.seg    = '0;
        dc.fstep  = '0;
        d_ill     = 1'b0;
        d_vbad    = 1'b0;
        d_vl      = '0;
        d_vtype   = '0;

        // ----- memory
        eewb  = f3[1:0];
        nf    = {1'b0, ins[31:29]} + 4'd1;
        mop   = {1'b0, ins[27:26]};
        lumop = rs2;
        emul  = $signed({2'b0, eewb}) - $signed({2'b0, sewb}) + lm;
        evl   = '0;
        w2    = lm + 4'sd1;     // a widening destination's EMUL
        nx    = '0;
        avl   = '0;
        keep  = 1'b0;
        nlm   = '0;
        nsb   = '0;
        nvlp  = '0;
        nvlmax = '0;
        arith  = 1'b0;
        cop    = '0;
        fp_    = '0;

        if (!opv) begin
            dc.kind    = VK_MEM;
            dc.store   = ins[5];
            dc.abp     = eewb;      // the index, for indexed
            dc.dbp     = eewb;      // the data, for unit-stride and strided
            dc.wbp     = eewb;
            dc.bvec    = 1'b0;
            dc.fields  = nf;
            dc.first   = {1'b0, vstart_q};
            dc.fstep   = 4'd1 << eewb;
            dc.seg     = 64'(nf) << eewb;
            dc.fregs   = gregs(emul);
            if (ins[28]) begin
                d_ill = 1'b1;                       // mew: EEW past 64
            end else if (mop == 3'd0 && lumop == 5'b01000) begin
                // vl<nf>r / vs<nf>r: whole registers, whatever vtype says,
                // in elements of EEW so that vstart counts them.
                evl       = 8'({4'b0, nf} << (3'd4 - {1'b0, eewb}));
                dc.act    = 1'b0;
                dc.last   = evl;
                dc.fields = 4'd1;
                dc.seg    = 64'd1 << eewb;
                dc.first  = '0;     // from 0, skipping below vstart, as the address runs
                dc.burst  = 1'b1;
                d_ill = mk || (nf & (nf - 4'd1)) != '0 || (dc.store && f3 != 3'b000)
                     || {1'b0, vstart_q} >= evl || (rd & 5'(nf - 4'd1)) != '0;
            end else if (mop == 3'd0 && lumop == 5'b01011) begin
                // vlm / vsm: a mask register's ceil(vl / 8) bytes.
                dc.act    = 1'b0;
                dc.last   = (vl_q + 8'd7) >> 3;
                dc.dbp    = 2'd0;
                dc.wbp    = 2'd0;
                dc.seg    = 64'd1;
                dc.fstep  = 4'd1;
                dc.fregs  = 4'd1;
                dc.first  = '0;
                dc.burst  = 1'b1;
                d_ill = mk || nf != 4'd1 || f3 != 3'b000 || vill_q || vstart_q >= 7'd16;
            end else if ((mop == 3'd0 && lumop != 5'b00000 && (dc.store || lumop != 5'b10000))
                         || vill_q || (mk && rd == 5'd0 && !dc.store)) begin
                d_ill = 1'b1;
            end else if (mop[0]) begin
                // Indexed: the data at SEW in LMUL's group, the index at
                // the encoding's width with the EMUL that keeps the count.
                dc.indexed = 1'b1;
                dc.dbp     = sewb;
                dc.wbp     = sewb;
                dc.fstep   = 4'd1 << sewb;
                dc.fregs   = gregs(lm);
                d_ill = !emul_ok(emul) || !segment_ok(rd, nf, lm) || {1'b0, vstart_q} >= vlmax
                     || (mk && rs2 == 5'd0)
                     || (dc.store ? (mk && rd == 5'd0) || !src_overlap_ok(rs2, {1'b0, eewb}, emul, rd, {1'b0, sewb}, lm)
                                  : nf == 4'd1 ? !reg_overlap_ok(rs2, rd, emul, lm)
                                               : !disjoint(rs2, rd, emul, lm, nf));
            end else begin
                // Unit-stride and strided: from element 0, skipping those
                // below vstart, so that the address only ever adds.
                dc.strided = mop == 3'd2;
                dc.ffirst  = mop == 3'd0 && lumop == 5'b10000;
                dc.first   = '0;
                dc.burst   = !dc.strided && nf == 4'd1 && !(dc.store && mk);
                if (dc.strided) dc.seg = x2;
                d_ill = !emul_ok(emul) || !aligned(rd, emul) || !segment_ok(rd, nf, emul)
                     || {1'b0, vstart_q} >= vlmax || (dc.store && mk && rd == 5'd0);
            end
        end else if (f3 == OPCFG) begin
            // ----- vsetvli, vsetivli, vsetvl
            dc.kind = VK_VSET;
            if (!ins[31])                  nx = {53'b0, ins[30:20]};
            else if (ins[31:30] == 2'b11)  nx = {54'b0, ins[29:20]};
            else if (ins[31:25] == 7'b1000000) nx = x2;
            else                           d_ill = 1'b1;
            if (ins[31:30] == 2'b11) avl = {59'b0, rs1};
            else if (rs1 != 5'd0)    avl = x1;
            else if (rd != 5'd0)     avl = '1;      // VLMAX
            else begin
                // rd = rs1 = x0 keeps vl: allowed only where SEW/LMUL
                // (and so VLMAX) stays as it is.
                avl  = {56'b0, vl_q};
                keep = 1'b1;
            end
            nlm    = {nx[2], nx[2:0]};
            nsb    = nx[4:3];
            nvlp   = nlm + 4'sd4 - $signed({2'b0, nsb});
            nvlmax = nvlp[3] ? 8'd0 : 8'd1 << nvlp[2:0];
            d_vbad = nx[63:8] != '0 || nx[2:0] == 3'b100 || nx[5] || $signed({2'b0, nsb}) > nlm + 4'sd3
                  || (keep && (vill_q || lm - $signed({2'b0, sewb}) != nlm - $signed({2'b0, nsb})));
            d_vtype = d_vbad ? 8'd0 : nx[7:0];
            d_vl    = d_vbad ? 8'd0 : (avl[63:8] == 56'd0 && avl[7:0] < nvlmax) ? avl[7:0] : nvlmax;
        end else if (vill_q) begin
            d_ill = 1'b1;
        end else if (opf) begin
            // ----- OPFVV, OPFVF. F must be on, and frm valid, for every one.
            arith = sewb[1];
            dc.kind = VK_FP;
            if (fs_off_q || frm_q > 3'd4) d_ill = 1'b1;
            else case (f6)
                6'b000000, 6'b000010, 6'b000100, 6'b000110, 6'b001000, 6'b001001, 6'b001010,
                6'b100000, 6'b100100, 6'b101000, 6'b101001, 6'b101010, 6'b101011,
                6'b101100, 6'b101101, 6'b101110, 6'b101111:
                    d_ill = !arith || single;
                6'b100001, 6'b100111:                       // vfrdiv.vf vfrsub.vf
                    d_ill = vv || !arith || single;
                6'b001110: begin                            // vfslide1up
                    d_ill   = vv || !arith || single || rd == rs2;
                    dc.kind = VK_EW;
                    dc.am   = AM_UP1;
                end
                6'b001111: begin                            // vfslide1down
                    d_ill   = vv || !arith || single;
                    dc.kind = VK_EW;
                    dc.am   = AM_DOWN1;
                end
                6'b110000, 6'b110010, 6'b110100, 6'b110110, 6'b111000,
                6'b111100, 6'b111101, 6'b111110, 6'b111111: begin
                    // Widening: singles in, doubles out.
                    dc.wbp = 2'd3;
                    dc.dbp = 2'd3;
                    if (f6 == 6'b110100 || f6 == 6'b110110) dc.abp = 2'd3;
                    d_ill = sewb != 2'd2 || !emul_ok(w2) || sv || dbad || !aligned(rd, w2) || (mk && rs2 == 5'd0)
                         || ((f6 == 6'b110100 || f6 == 6'b110110) ? !aligned(rs2, w2)
                                                                  : !reg_overlap_ok(rs2, rd, lm, w2))
                         || (vv && ((mk && rs1 == 5'd0) || !reg_overlap_ok(rs1, rd, lm, w2)));
                end
                6'b011000, 6'b011001, 6'b011011, 6'b011100, 6'b011101, 6'b011111: begin
                    // The compares, into a mask; vmfgt and vmfge only as .vf.
                    dc.wbit = 1'b1;
                    d_ill = (vv && (f6 == 6'b011101 || f6 == 6'b011111)) || !arith || sv || !aligned(rs2, lm)
                         || (mk && rs2 == 5'd0) || (vv && (!aligned(rs1, lm) || (mk && rs1 == 5'd0)))
                         || !mask_dst_ok(rs2, rd, lm) || (vv && !mask_dst_ok(rs1, rd, lm));
                end
                6'b010111: begin                            // vfmerge.vfm, vfmv.v.f
                    dc.kind = VK_EW;
                    dc.act  = 1'b0;
                    d_ill = vv || !arith || sv || !aligned(rd, lm)
                         || (mk ? rd == 5'd0 || rs2 == 5'd0 || !aligned(rs2, lm) : rs2 != 5'd0);
                end
                6'b010000: begin                            // vfmv.f.s, vfmv.s.f
                    d_ill = !arith || mk || sv || (vv ? rs1 != 5'd0 : rs2 != 5'd0);
                    if (vv) dc.kind = VK_MV0;
                    else begin
                        dc.kind = VK_EW;
                        dc.last = vl_q != '0 ? 8'd1 : 8'd0;
                    end
                end
                6'b010011:                                  // VFUNARY1
                    d_ill = vv ? !(rs1 == 5'b00000 || rs1 == 5'b00100 || rs1 == 5'b00101 || rs1 == 5'b10000)
                                 || !arith || single_u
                               : 1'b1;
                6'b010010: begin                            // VFUNARY0: the conversions
                    cop = rs1[2:0];
                    if (!vv || rs1[4:3] == 2'b11) d_ill = 1'b1;
                    else if (rs1[4:3] == 2'b00) begin
                        d_ill = cop == 3'd4 || cop == 3'd5 || !arith || single_u;
                    end else if (rs1[4:3] == 2'b01) begin
                        // Widening: f->f from halves or singles, integer->float
                        // from 16 or 32 bits, float->integer from singles.
                        dc.wbp = sewb + 2'd1;
                        d_ill = (cop == 3'd5 ? 1'b1 : (cop == 3'd2 || cop == 3'd3 || cop == 3'd4)
                                                      ? !(sewb == 2'd1 || sewb == 2'd2) : sewb != 2'd2)
                             || !emul_ok(w2) || sv || dbad || (mk && rs2 == 5'd0) || !aligned(rd, w2)
                             || !reg_overlap_ok(rs2, rd, lm, w2);
                    end else begin
                        // Narrowing: from singles to 16 bits, from doubles to 32.
                        dc.abp = sewb + 2'd1;
                        d_ill = ((cop == 3'd2 || cop == 3'd3 || cop == 3'd5) ? sewb != 2'd2
                                                                            : !(sewb == 2'd1 || sewb == 2'd2))
                             || !emul_ok(w2) || sv || dbad || (mk && rs2 == 5'd0) || !aligned(rd, lm)
                             || !reg_overlap_ok(rs2, rd, w2, lm);
                    end
                end
                6'b000001, 6'b000011, 6'b000101, 6'b000111: begin  // vfred*
                    dc.kind = VK_FRED;
                    dc.wi   = WI_ZERO;
                    d_ill = !vv || !arith || sv || !aligned(rs2, lm) || (mk && (rs2 == 5'd0 || rs1 == 5'd0));
                end
                6'b110001, 6'b110011: begin                 // vfwred*
                    dc.kind = VK_FRED;
                    dc.wi   = WI_ZERO;
                    dc.bbp  = 2'd3;
                    dc.dbp  = 2'd3;
                    dc.wbp  = 2'd3;
                    d_ill = !vv || sewb != 2'd2 || sv || (mk && (rs2 == 5'd0 || rs1 == 5'd0))
                         || !src_overlap_ok(rs2, {1'b0, sewb}, lm, rs1, {1'b0, sewb} + 3'd1, 4'sd0);
                end
                default: d_ill = 1'b1;
            endcase
        end else if (!opm) begin
            // ----- OPIVV, OPIVX, OPIVI
            case (f6)
                6'b000000, 6'b001001, 6'b001010, 6'b001011, 6'b100101, 6'b101000, 6'b101001,
                6'b101010, 6'b101011, 6'b010100, 6'b010101:
                    d_ill = single;
                6'b000010, 6'b000001, 6'b000100, 6'b000101, 6'b000110, 6'b000111:
                    d_ill = vi || single;
                6'b000011: d_ill = vv || single;                    // vrsub
                6'b110101: begin                                    // vwsll
                    dc.wbp = sewb + 2'd1;
                    d_ill = sewb == 2'd3 || !emul_ok(w2) || sv || dbad || !aligned(rd, w2) || (mk && rs2 == 5'd0)
                         || !reg_overlap_ok(rs2, rd, lm, w2)
                         || (vv && ((mk && rs1 == 5'd0) || !reg_overlap_ok(rs1, rd, lm, w2)));
                end
                6'b001100: begin                                    // vrgather
                    dc.am = AM_GATHER;
                    d_ill = single || rd == rs2 || (vv && rd == rs1);
                end
                6'b001110:
                    if (vv) begin                                   // vrgatherei16
                        dc.am  = AM_GATHER;
                        dc.bbp = 2'd1;
                        d_ill = sv || dbad || !emul_ok(4'sd1 - $signed({2'b0, sewb}) + lm) || !aligned(rs2, lm)
                             || (mk && (rs2 == 5'd0 || rs1 == 5'd0))
                             || !disjoint(rs1, rd, 4'sd1 - $signed({2'b0, sewb}) + lm, lm, 4'd1)
                             || !src_overlap_ok(rs1, 3'd1, 4'sd1 - $signed({2'b0, sewb}) + lm, rs2, {1'b0, sewb}, lm)
                             || rd == rs2;
                    end else begin                                  // vslideup
                        dc.am = AM_UP;
                        d_ill = single || rd == rs2;
                    end
                6'b001111: begin                                    // vslidedown
                    dc.am = AM_DOWN;
                    d_ill = vv || single;
                end
                6'b010000, 6'b010010: begin                         // vadc vsbc: v0 is the carry
                    dc.act = 1'b0;
                    d_ill = (f6 == 6'b010010 && vi) || !mk || rd == 5'd0 || sv || !aligned(rd, lm)
                         || !aligned(rs2, lm) || (vv && !aligned(rs1, lm));
                end
                6'b010001, 6'b010011: begin                         // vmadc vmsbc
                    dc.act  = 1'b0;
                    dc.wbit = 1'b1;
                    d_ill = (f6 == 6'b010011 && vi) || sv || !aligned(rs2, lm) || (vv && !aligned(rs1, lm))
                         || !mask_dst_ok(rs2, rd, lm) || (vv && !mask_dst_ok(rs1, rd, lm));
                end
                6'b010111: begin                                    // vmerge, vmv.v.*
                    dc.act = 1'b0;
                    d_ill = sv || !aligned(rd, lm) || (vv && !aligned(rs1, lm))
                         || (mk ? rd == 5'd0 || !aligned(rs2, lm) || rs2 == 5'd0 || (vv && rs1 == 5'd0)
                                : rs2 != 5'd0);
                end
                6'b011000, 6'b011001, 6'b011010, 6'b011011, 6'b011100, 6'b011101, 6'b011110, 6'b011111: begin
                    dc.wbit = 1'b1;
                    d_ill = ((f6 == 6'b011010 || f6 == 6'b011011) && vi) || ((f6 == 6'b011110 || f6 == 6'b011111) && vv)
                         || sv || !aligned(rs2, lm) || (mk && rs2 == 5'd0)
                         || (vv && (!aligned(rs1, lm) || (mk && rs1 == 5'd0)))
                         || !mask_dst_ok(rs2, rd, lm) || (vv && !mask_dst_ok(rs1, rd, lm));
                end
                6'b100000, 6'b100001, 6'b100010, 6'b100011:         // vsaddu vsadd vssubu vssub
                    d_ill = (f6[1] && vi) || single;
                6'b100111:
                    if (vi) begin                                   // vmv<nr>r.v: whole registers
                        dc.act  = 1'b0;
                        dc.abp  = 2'd3;
                        dc.wbp  = 2'd3;
                        dc.last = {3'b0, rs1 + 5'd1} << 1;
                        d_ill = mk || !(rs1 == 5'd0 || rs1 == 5'd1 || rs1 == 5'd3 || rs1 == 5'd7) || sv
                             || (rd & rs1) != '0 || (rs2 & rs1) != '0;
                    end else begin                                  // vsmul
                        dc.kind = VK_MD;
                        d_ill = single;
                    end
                6'b101100, 6'b101101, 6'b101110, 6'b101111: begin   // vnsrl vnsra vnclipu vnclip
                    dc.abp = sewb + 2'd1;
                    d_ill = sewb == 2'd3 || !emul_ok(w2) || sv || dbad || !aligned(rd, lm) || (mk && rs2 == 5'd0)
                         || !reg_overlap_ok(rs2, rd, w2, lm) || (vv && (!aligned(rs1, lm) || (mk && rs1 == 5'd0)));
                end
                6'b110000, 6'b110001: begin                         // vwredsumu vwredsum
                    dc.kind = VK_RED;
                    dc.wi   = WI_ZERO;
                    dc.dbp  = sewb + 2'd1;
                    dc.wbp  = sewb + 2'd1;
                    dc.bbp  = sewb + 2'd1;
                    d_ill = !vv || sewb == 2'd3 || sv || (mk && (rs2 == 5'd0 || rs1 == 5'd0))
                         || !src_overlap_ok(rs2, {1'b0, sewb}, lm, rs1, {1'b0, sewb} + 3'd1, 4'sd0);
                end
                default: d_ill = 1'b1;
            endcase
        end else begin
            // ----- OPMVV, OPMVX
            case (f6)
                6'b000000, 6'b000001, 6'b000010, 6'b000011, 6'b000100, 6'b000101, 6'b000110, 6'b000111: begin
                    dc.kind = VK_RED;
                    dc.wi   = WI_ZERO;
                    d_ill = !vv || sv || !aligned(rs2, lm) || (mk && (rs2 == 5'd0 || rs1 == 5'd0));
                end
                6'b001000, 6'b001001, 6'b001010, 6'b001011:         // vaaddu vaadd vasubu vasub
                    d_ill = single;
                6'b001110: begin                                    // vslide1up
                    dc.am = AM_UP1;
                    d_ill = vv || single || rd == rs2;
                end
                6'b001111: begin                                    // vslide1down
                    dc.am = AM_DOWN1;
                    d_ill = vv || single;
                end
                6'b010000:
                    if (vv) begin
                        if (rs1 == 5'b00000) begin                  // vmv.x.s
                            dc.kind = VK_MV0;
                            d_ill = mk || sv;
                        end else begin                              // vcpop.m, vfirst.m
                            dc.kind = VK_CNT;
                            d_ill = !(rs1 == 5'b10000 || rs1 == 5'b10001) || sv;
                        end
                    end else begin                                  // vmv.s.x
                        dc.last = vl_q != '0 ? 8'd1 : 8'd0;
                        d_ill = mk || rs2 != 5'd0 || sv;
                    end
                6'b010010:                                          // vzext, vsext, Zvbb's unary ops
                    if (!vv) d_ill = 1'b1;
                    else if (rs1[4:3] != 2'b00) begin
                        d_ill = rs1 == 5'b01011 || rs1 > 5'b01110 || single_u;
                    end else begin
                        // vf2 (11x), vf4 (10x), vf8 (01x): the source is
                        // SEW / factor wide with LMUL / factor.
                        fp_ = rs1[2:1] == 2'b11 ? 2'd1 : rs1[2:1] == 2'b10 ? 2'd2 : 2'd3;
                        dc.abp = sewb - fp_;
                        d_ill = rs1[2:1] == 2'b00 || sewb < fp_ || !emul_ok(lm - $signed({2'b0, fp_}))
                             || sv || dbad || !aligned(rd, lm) || (mk && rs2 == 5'd0)
                             || !reg_overlap_ok(rs2, rd, lm - $signed({2'b0, fp_}), lm);
                    end
                6'b010100:
                    if (!vv) d_ill = 1'b1;
                    else if (rs1 == 5'b10001)                       // vid.v
                        d_ill = rs2 != 5'd0 || sv || dbad || !aligned(rd, lm);
                    else if (rs1 == 5'b10000)                       // viota.m
                        d_ill = sv || dbad || !aligned(rd, lm) || !disjoint(rs2, rd, 4'sd0, lm, 4'd1);
                    else begin                                      // vmsbf vmsof vmsif
                        dc.wbit = 1'b1;
                        d_ill = !(rs1 == 5'b00001 || rs1 == 5'b00010 || rs1 == 5'b00011) || sv || dbad || rd == rs2;
                    end
                6'b010111: begin                                    // vcompress
                    dc.wi = WI_OUT;
                    d_ill = !vv || mk || sv || !disjoint(rs1, rd, 4'sd0, lm, 4'd1) || rs2 == rd
                         || !src_overlap_ok(rs2, {1'b0, sewb}, lm, rs1, 3'd7, 4'sd0);
                end
                6'b011000, 6'b011001, 6'b011010, 6'b011011, 6'b011100, 6'b011101, 6'b011110, 6'b011111: begin
                    dc.wbit = 1'b1;                                 // the mask logicals
                    d_ill = !vv || mk || sv;
                end
                6'b100000, 6'b100001, 6'b100010, 6'b100011,         // vdivu vdiv vremu vrem
                6'b100100, 6'b100101, 6'b100110, 6'b100111,         // vmulhu vmul vmulhsu vmulh
                6'b101001, 6'b101011, 6'b101101, 6'b101111: begin   // vmadd vnmsub vmacc vnmsac
                    dc.kind = VK_MD;
                    d_ill = single;
                end
                6'b110000, 6'b110001, 6'b110010, 6'b110011, 6'b110100, 6'b110101, 6'b110110, 6'b110111,
                6'b111000, 6'b111010, 6'b111011, 6'b111100, 6'b111101, 6'b111110, 6'b111111: begin
                    // Widening: a 2*SEW result in a 2*LMUL group; the .w
                    // forms (1101xx) take vs2 already wide.
                    if (f6[5:3] == 3'b111) dc.kind = VK_MD;
                    dc.wbp = sewb + 2'd1;
                    dc.dbp = sewb + 2'd1;
                    if (f6[5:2] == 4'b1101) dc.abp = sewb + 2'd1;
                    d_ill = (f6 == 6'b111110 && vv) || sewb == 2'd3 || !emul_ok(w2) || sv || dbad
                         || !aligned(rd, w2) || (mk && rs2 == 5'd0)
                         || (f6[5:2] == 4'b1101 ? !aligned(rs2, w2) : !reg_overlap_ok(rs2, rd, lm, w2))
                         || (vv && ((mk && rs1 == 5'd0) || !reg_overlap_ok(rs1, rd, lm, w2)));
                end
                default: d_ill = 1'b1;
            endcase
        end

        // ----- the word path: a doubleword of elements at a time, for the
        // common integer operations (all at vstart 0, which arithmetic
        // needs anyway), and the multiplies below e64.
        dc.sw  = SW_NONE;
        dc.ssa = 1'b0;
        dc.ssb = 1'b0;
        if (opv && !d_ill && f3 != OPCFG && !opf && dc.am == AM_I && dc.wi == WI_I) begin
            if (!opm) begin
                case (f6)
                    6'b000000: dc.sw = SW_ADD;
                    6'b000010: dc.sw = SW_SUB;
                    6'b000011: dc.sw = SW_RSUB;
                    6'b000100: dc.sw = SW_MINU;
                    6'b000101: dc.sw = SW_MIN;
                    6'b000110: dc.sw = SW_MAXU;
                    6'b000111: dc.sw = SW_MAX;
                    6'b001001: dc.sw = SW_AND;
                    6'b001010: dc.sw = SW_OR;
                    6'b001011: dc.sw = SW_XOR;
                    6'b010111: dc.sw = SW_MERGE;
                    6'b011000: dc.sw = SW_SEQ;
                    6'b011001: dc.sw = SW_SNE;
                    6'b011010: dc.sw = SW_SLTU;
                    6'b011011: dc.sw = SW_SLT;
                    6'b011100: dc.sw = SW_SLEU;
                    6'b011101: dc.sw = SW_SLE;
                    6'b011110: dc.sw = SW_SGTU;
                    6'b011111: dc.sw = SW_SGT;
                    6'b100000: dc.sw = SW_SADDU;
                    6'b100001: dc.sw = SW_SADD;
                    6'b100010: dc.sw = SW_SSUBU;
                    6'b100011: dc.sw = SW_SSUB;
                    default: ;
                endcase
            end else begin
                case (f6)
                    6'b011000: dc.sw = SW_MANDN;
                    6'b011001: dc.sw = SW_MAND;
                    6'b011010: dc.sw = SW_MOR;
                    6'b011011: dc.sw = SW_MXOR;
                    6'b011100: dc.sw = SW_MORN;
                    6'b011101: dc.sw = SW_MNAND;
                    6'b011110: dc.sw = SW_MNOR;
                    6'b011111: dc.sw = SW_MXNOR;
                    6'b010000: if (dc.kind == VK_CNT) dc.sw = SW_CNT;
                    6'b100100: if (sewb != 2'd3) dc.sw = SW_MULH;                       // vmulhu
                    6'b100101: if (sewb != 2'd3) dc.sw = SW_MUL;
                    6'b100110: if (sewb != 2'd3) begin dc.sw = SW_MULH; dc.ssa = 1'b1; end  // vmulhsu
                    6'b100111: if (sewb != 2'd3) begin dc.sw = SW_MULH; dc.ssa = 1'b1; dc.ssb = 1'b1; end
                    6'b101001: if (sewb != 2'd3) dc.sw = SW_MADD;
                    6'b101011: if (sewb != 2'd3) dc.sw = SW_NMSUB;
                    6'b101101: if (sewb != 2'd3) dc.sw = SW_MACC;
                    6'b101111: if (sewb != 2'd3) dc.sw = SW_NMSAC;
                    6'b111000: dc.sw = SW_WMUL;                                         // vwmulu
                    6'b111010: begin dc.sw = SW_WMUL; dc.ssa = 1'b1; end                // vwmulsu
                    6'b111011: begin dc.sw = SW_WMUL; dc.ssa = 1'b1; dc.ssb = 1'b1; end
                    6'b111100: dc.sw = SW_WMACC;                                        // vwmaccu
                    6'b111101: begin dc.sw = SW_WMACC; dc.ssa = 1'b1; dc.ssb = 1'b1; end
                    6'b111110: begin dc.sw = SW_WMACC; dc.ssa = 1'b1; end               // vwmaccus
                    6'b111111: begin dc.sw = SW_WMACC; dc.ssb = 1'b1; end               // vwmaccsu
                    default: ;
                endcase
            end
        end
    end

    // ------------------------------------------------------------------
    // The register file and the element reads
    // ------------------------------------------------------------------
    logic [7:0]  i, cnt, outp;      // the element, a running count, vcompress's next slot
    logic [7:0]  gidx;              // a gather's index (vrgather.vv, vrgatherei16)
    logic        g_oob;             // ... past VLMAX: the result is 0
    logic [3:0]  j;                 // the field (segment accesses)
    logic [4:0]  freg;              // the field's register group
    logic [63:0] eaddr;             // unit-stride and strided: element i's address
    logic [63:0] faddr;             // the field's address
    logic [63:0] a, b, dv;          // the element's operands: vs2's, vs1's (or the scalar), vd's
    // a and b sign-extended from SEW (and a from 2*SEW, for the narrowing
    // shifts), made as they are loaded: SEW is fixed for the instruction,
    // and the fixed-point paths that start from them are the longest.
    logic [63:0] sa_q, sb_q, sa2_q;
    logic        c0;                // v0's bit for it
    logic        ma, mb;            // vs2's and vs1's mask bits for it
    logic [63:0] acc;               // a reduction's accumulator; a count
    logic        found;
    logic [63:0] t0, t1;            // FP steps' results: converted operands, a multiply's high half
    logic [1:0]  fstep;
    logic        sat_q;
    logic [4:0]  fl_q;
    logic [63:0] ld_q;
    logic        cut;               // fault-only-first ended it early

    logic [5:0]   ra_addr, rb_addr, rc_addr, w_addr;
    logic [63:0]  ra_data, rb_data, rc_data, w_data, w_mask;
    logic         w_en;
    logic [127:0] v0;
    // A result is written a cycle after it is computed, from flops, so
    // that the element's arithmetic and the register file's merge are not
    // one path. Nothing reads it back in that cycle: every write is
    // followed by V_NEXT, V_DONE, or (a segment load's next field, a
    // different register) V_RD, whose operands are read the cycle after.
    logic [5:0]   wq_addr;
    logic [63:0]  wq_data, wq_mask;
    logic         wq_en;
    // Whether this instruction has written a register: a fault-only-first
    // segment load can write element 0's first fields before a later one
    // faults, and the trap must then leave VS Dirty.
    always_ff @(posedge clk)
        if (rst || start) wrote <= 1'b0;
        else if (w_en && !kill) wrote <= 1'b1;
    always_ff @(posedge clk) begin
        wq_en   <= !rst && !kill && w_en;
        wq_addr <= w_addr;
        wq_data <= w_data;
        wq_mask <= w_mask;
    end
    vregfile u_vrf (
        .clk, .rst,
        .ra_addr, .ra_data, .rb_addr, .rb_data, .rc_addr, .rc_data,
        .we(wq_en), .waddr(wq_addr), .wdata(wq_data), .wmask(wq_mask),
        .v0, .dbg_addr, .dbg_data
    );

    // Declared ahead of first use (Vivado warns on forward references).
    logic [4:0]  wd;            // burst: next doubleword to offer
    logic [4:0]  sd;            // word path: doubleword to read next
    logic [4:0]  sw_src;        // word path: source doubleword index
    logic [63:0] w4_cnt;        // word path: masked bits for vcpop.m / vfirst.m

    // What A reads for element i: element i of vs2, a slide's or gather's
    // other element, an index (indexed accesses), or a mask bit.
    logic [7:0]  a_idx;
    logic        a_oob;         // the element read is past the end: the result is 0
    wire  [63:0] off = cfg.scalar;
    wire         off_ge_vlmax = off[63:8] != 56'd0 || off[7:0] >= vlmax;
    always_comb begin
        a_idx = i;
        a_oob = 1'b0;
        case (cfg.am)
            AM_UP:     a_idx = i - off[7:0];
            AM_DOWN: begin
                a_idx = i + off[7:0];
                a_oob = off_ge_vlmax || {1'b0, i} + {1'b0, off[7:0]} >= {1'b0, vlmax};
            end
            AM_UP1:    a_idx = i - 8'd1;
            AM_DOWN1:  a_idx = i + 8'd1;
            AM_GATHER: begin
                a_idx = cfg.bvec ? gidx : off[7:0];
                a_oob = cfg.bvec ? g_oob : off_ge_vlmax;
            end
            default: ;
        endcase
    end
    // Mask-bit operands: vcpop, vfirst, viota, vmsbf/of/if, the mask
    // logicals (vs2's), and vcompress and the mask logicals (vs1's).
    // (A load's or store's funct3 and funct6 are its width and nf: not these.)
    wire a_mbit = opv && ((cfg.kind == VK_CNT) || (opm && f6 == 6'b010100 && rs1 != 5'b10001)
                          || (opm && f6[5:3] == 3'b011));
    wire b_mbit = opv && opm && (f6 == 6'b010111 || f6[5:3] == 3'b011);

    wire [8:0]  la = eloc(rs2, a_idx, cfg.abp);
    wire [11:0] lma = mloc(rs2, i);
    wire [8:0]  lb = eloc(rs1, st == V_INIT ? 8'd0 : i, cfg.bbp);
    wire [11:0] lmb = mloc(rs1, i);
    // C: vd's element (its old value), or a store's data.
    wire [8:0]  lc = cfg.kind == VK_MEM ? eloc(freg, i, cfg.dbp) : eloc(rd, i, cfg.dbp);
    assign ra_addr = st == V_SW ? {rs2, 1'b0} + {1'b0, sw_src} : a_mbit ? lma[11:6] : la[8:3];
    assign rb_addr = st == V_SW ? {rs1, 1'b0} + {1'b0, sw_src} : b_mbit ? lmb[11:6] : lb[8:3];
    assign rc_addr = st == V_BURST ? {rd, 1'b0} + {1'b0, wd} : st == V_SW ? {rd, 1'b0} + {1'b0, sd} : lc[8:3];
    wire [63:0] ra_el = (ra_data >> {la[2:0], 3'b000}) & emask(cfg.abp);
    wire [63:0] rb_el = (rb_data >> {lb[2:0], 3'b000}) & emask(cfg.bbp);
    wire [63:0] rc_el = (rc_data >> {lc[2:0], 3'b000}) & emask(cfg.dbp);
    wire        ra_bit = ra_data[lma[5:0]];
    wire        rb_bit = rb_data[lmb[5:0]];

    // ------------------------------------------------------------------
    // Shared element datapath: one clz64, one cpop64, one 130-bit barrel
    // right-shifter, and one 66-bit add/sub unit shared across V_EX,
    // V_UNIT, V_SW (vcpop/vfirst), and FP estimates. Common integer ops
    // (add/sub/min/max/logic/merge/cmp/sat/mask-logic/cnt/wmul/wmacc) run
    // unconditionally on V_SW (rtl/vsimd.sv) and are omitted from V_EX.
    // ------------------------------------------------------------------
    logic [63:0] ew_res;
    logic        ew_bit, ew_sat, ew_wr;
    // The rounding fixed-point ops (vssrl, vssra, the narrowing shifts and
    // clips, the averaging adds) take two cycles in V_EX: the add or shift
    // and the bits it drops, registered (kq, hq, rq), then the rounding
    // increment and saturation. In one, they were the longest path.
    logic [65:0] fx_kept, kq;
    logic        fx_half, fx_rest, hq, rq, fx_s2;
    wire fx_op = cfg.kind == VK_EW && cfg.am == AM_I && !opf
              && (opm ? f6[5:2] == 4'b0010
                      : f6 == 6'b101010 || f6 == 6'b101011 || f6[5:2] == 4'b1011);

    wire s64 = sewb == 2'd3;
    wire [63:0] umax = emask(sewb);
    wire [63:0] smax = umax >> 1;
    wire [63:0] smin = ~smax;
    // The bits above a signed SEW-bit range. Whether a sum in hand
    // fits is whether those bits all match its sign: a test of bits,
    // not a second carry chain after the one that made the sum.
    wire [64:0] hi_s = {1'b1, smin};
    wire [5:0]  sh   = b[5:0] & (sewbits[5:0] - 6'd1);
    wire [1:0]  wb_w = sewb + 2'd1;
    wire [63:0] ua2  = a & emask(wb_w);
    wire [5:0]  sh2  = b[5:0] & ({sewbits[4:0], 1'b0} - 6'd1);
    wire [63:0] rev_a = rev64(a);

    // Single shared clz64 and cpop64 trees (V_SW vfirst/vcpop, V_EX vclz/vctz/vcpop).
    logic [63:0] sh_clz_in;
    always_comb begin
        if (st == V_SW)                              sh_clz_in = rev64(w4_cnt);
        else if (opm && f6 == 6'b010010 && rs1[0])   sh_clz_in = rev_a;       // vctz
        else                                         sh_clz_in = a;           // vclz
    end
    wire [6:0] clz_out  = clz64(sh_clz_in);
    wire [6:0] cpop_out = cpop64(st == V_SW ? w4_cnt : a);

    // Single shared 130-bit right-shifter (6-bit amount): handles vror/vrol,
    // vsll/vwsll/vsrl/vsra, vssrl/vssra/vnsrl/vnsra/vnclip*, vrev8/vbrev.
    // Left shifts bit-reverse in/out.
    logic [65:0] sh_hi;
    logic [63:0] sh_lo;
    logic [5:0]  sh_amt;
    logic        sh_arith;
    always_comb begin
        logic [63:0] r64;
        r64      = rep(a, sewb);
        sh_hi    = {2'b0, a};
        sh_lo    = 64'd0;
        sh_amt   = sh;
        sh_arith = 1'b0;
        if (!opm) begin
            case (f6)
                6'b010100, 6'b010101: begin
                    // vror, and vrol (f6[0] && !vi)
                    sh_hi = {2'b0, (f6[0] && !vi) ? rev64(r64) : r64};
                    sh_lo = (f6[0] && !vi) ? rev64(r64) : r64;
                end
                6'b100101: begin                    // vsll
                    sh_hi = {2'b0, rev_a};
                end
                6'b110101: begin                    // vwsll
                    sh_hi  = {2'b0, rev_a};
                    sh_amt = sh2;
                end
                6'b101001: begin                    // vsra
                    sh_hi    = {{2{sa_q[63]}}, sa_q};
                    sh_arith = 1'b1;
                end
                6'b101010, 6'b101011: begin         // vssrl, vssra
                    sh_hi    = f6[0] ? {{2{sa_q[63]}}, sa_q} : {2'b0, a};
                    sh_arith = f6[0];
                end
                6'b101100, 6'b101101, 6'b101110, 6'b101111: begin
                    // vnsrl, vnsra, vnclipu, vnclip
                    sh_hi    = f6[0] ? {{2{sa2_q[63]}}, sa2_q} : {2'b0, ua2};
                    sh_amt   = sh2;
                    sh_arith = f6[0];
                end
                default: ;                          // vsrl
            endcase
        end else begin
            // vrev8, vbrev
            sh_hi  = {2'b0, rs1[1] ? rev_a : bswap(a)};
            sh_amt = 6'(7'd64 - sewbits);
        end
    end
    wire [129:0] sh_raw    = {sh_hi, sh_lo};
    wire [129:0] sh_out    = sh_arith ? $unsigned($signed(sh_raw) >>> sh_amt) : (sh_raw >> sh_amt);
    wire [63:0]  sh_rev_hi = rev64(sh_out[127:64]);
    wire [63:0]  sh_rev_lo = rev64(sh_out[63:0]);

    // Single shared 66-bit add/sub unit for V_EX: as_y = as_a +/- as_b +/- as_cin.
    // Serves vadc/vsbc/vmadc/vmsbc, vaadd*/vasub*, vwadd*/vwsub*, fixed-point
    // rounding (fx_s2), and integer reductions (VK_RED). Kept separate from
    // V_UNIT's muldiv result so md_result does not create a false path into ew_res.
    logic [65:0] as_a, as_b;
    logic        as_sub, as_cin;
    always_comb begin
        logic [63:0] sacc;
        sacc   = sx(acc, sewb);
        as_a   = {2'b0, a};
        as_b   = {2'b0, b};
        as_sub = 1'b0;
        as_cin = 1'b0;
        if (cfg.kind == VK_RED) begin
            if (!opm) begin
                // vwredsum(u)
                as_a = {2'b0, acc};
                as_b = f6[0] ? {{2{sa_q[63]}}, sa_q} : {2'b0, a};
            end else if (f6[2]) begin
                // vredminu, vredmin, vredmaxu, vredmax: as_y[65] means pick a
                as_a   = f6[1] ? (f6[0] ? {{2{sacc[63]}}, sacc} : {2'b0, acc & umax})
                               : (f6[0] ? {{2{sa_q[63]}}, sa_q} : {2'b0, a});
                as_b   = f6[1] ? (f6[0] ? {{2{sa_q[63]}}, sa_q} : {2'b0, a})
                               : (f6[0] ? {{2{sacc[63]}}, sacc} : {2'b0, acc & umax});
                as_sub = 1'b1;
            end else begin
                // vredsum
                as_a = {2'b0, acc};
                as_b = {2'b0, a};
            end
        end else if (fx_op && fx_s2) begin
            // Second cycle of rounding fixed-point ops
            as_a   = kq;
            as_b   = 66'd0;
            as_cin = (!opm && f6[5:2] == 4'b1011 && !f6[1])
                   ? 1'b0
                   : rnd_inc(vxrm_q, kq[0], hq, rq);
        end else if (!opm) begin
            // vadc, vsbc, vmadc, vmsbc
            as_a   = {2'b0, a};
            as_b   = {2'b0, b & umax};
            as_sub = f6[1];
            as_cin = f6[0] ? (mk && c0) : c0;
        end else if (f6[5:2] == 4'b0010) begin
            // vaaddu, vaadd, vasubu, vasub
            as_a   = f6[0] ? {{2{sa_q[63]}}, sa_q} : {2'b0, a};
            as_b   = f6[0] ? {{2{sb_q[63]}}, sb_q} : {2'b0, b & umax};
            as_sub = f6[1];
        end else begin
            // vwadd*, vwsub* (f6[5:3] == 3'b110)
            as_a   = f6[2] ? (f6[0] ? {{2{sa2_q[63]}}, sa2_q} : {2'b0, ua2})
                           : (f6[0] ? {{2{sa_q[63]}}, sa_q} : {2'b0, a});
            as_b   = f6[0] ? {{2{sb_q[63]}}, sb_q} : {2'b0, b};
            as_sub = f6[1];
        end
    end
    wire [65:0] as_y = as_a + (as_sub ? ~as_b : as_b) + {65'b0, as_sub ? !as_cin : as_cin};

    always_comb begin
        logic over, under;
        ew_res  = '0;
        ew_bit  = 1'b0;
        ew_sat  = 1'b0;
        ew_wr   = 1'b1;
        fx_kept = sh_out[129:64];
        fx_half = sh_out[63];
        fx_rest = sh_out[62:0] != '0;
        over    = 1'b0;
        under   = 1'b0;

        if (cfg.am != AM_I) begin
            // Slides and gathers: an element of vs2, or 0 past the end.
            // vslideup leaves the elements below its offset alone, and
            // vslide1up/down bring the scalar in at their ends.
            ew_res = a_oob ? '0 : a;
            if (cfg.am == AM_UP && (off[63:8] != 56'd0 || i < off[7:0])) ew_wr = 1'b0;
            if (cfg.am == AM_UP1 && i == 8'd0) ew_res = b;
            if (cfg.am == AM_DOWN1 && i + 8'd1 == vl_q) ew_res = b;
        end else if (opf) begin
            // vfmerge, vfmv.v.f, vfmv.s.f: the scalar, or (vfmerge) vs2's
            // element where v0 is clear.
            ew_res = mk && !c0 ? a : b;
        end else if (!opm) begin
            case (f6)
                6'b000001: ew_res = a & ~b;
                6'b010100, 6'b010101:                        // vror, vrol (Zvkb)
                    ew_res = (f6[0] && !vi) ? sh_rev_lo : sh_out[63:0];
                6'b110101, 6'b100101:                        // vwsll, vsll
                    ew_res = sh_rev_hi;
                6'b010000, 6'b010010:                        // vadc, vsbc
                    ew_res = as_y[63:0];
                6'b010001: ew_bit = as_y[sewbits];           // vmadc
                6'b010011: ew_bit = as_y[65];                // vmsbc
                6'b100111: ew_res = a;                       // vmv<nr>r
                6'b101000, 6'b101001:                        // vsrl, vsra
                    ew_res = sh_out[127:64];
                6'b101010, 6'b101011:                        // vssrl, vssra
                    ew_res = as_y[63:0];
                6'b101100, 6'b101101, 6'b101110, 6'b101111: begin
                    // vnsrl, vnsra, vnclipu, vnclip
                    ew_res = as_y[63:0];
                    if (f6[1]) begin
                        if (f6[0]) begin
                            over   = !as_y[65] && (as_y[64:0] & hi_s) != '0;
                            under  =  as_y[65] && (~as_y[64:0] & hi_s) != '0;
                            ew_sat = over || under;
                            if (over)  ew_res = smax;
                            if (under) ew_res = smin;
                        end else if ((as_y & ~{2'b0, umax}) != '0) begin
                            ew_sat = 1'b1;
                            ew_res = umax;
                        end
                    end
                end
                default: ;
            endcase
        end else begin
            case (f6)
                6'b001000, 6'b001001, 6'b001010, 6'b001011: begin
                    // vaaddu, vaadd, vasubu, vasub: with one more bit, halved
                    // under vxrm.
                    fx_kept = $signed(as_y) >>> 1;
                    fx_half = as_y[0];
                    fx_rest = 1'b0;
                    ew_res  = as_y[63:0];
                end
                6'b010000: ew_res = b;                       // vmv.s.x
                6'b010010:
                    case (rs1)
                        5'b01000: ew_res = brev8(a);
                        5'b01001, 5'b01010: ew_res = sh_out[127:64];
                        5'b01100: ew_res = {57'b0, clz_out - (7'd64 - sewbits)};
                        5'b01101: ew_res = {57'b0, clz_out > sewbits ? sewbits : clz_out};
                        5'b01110: ew_res = {57'b0, cpop_out};
                        // vzext, vsext (rs1 bit 0)
                        default:  ew_res = rs1[0] ? sx(a, cfg.abp) : a;
                    endcase
                6'b010100:
                    case (rs1)
                        5'b10001: ew_res = {56'b0, i};               // vid
                        5'b10000: ew_res = {56'b0, cnt};             // viota
                        5'b00001: ew_bit = !found && !ma;            // vmsbf
                        5'b00011: ew_bit = !found;                   // vmsif
                        default:  ew_bit = !found && ma;             // vmsof
                    endcase
                6'b010111: begin                             // vcompress
                    ew_res = a;
                    ew_wr  = mb;
                end
                // Widening add and subtract (.w: vs2 already wide).
                6'b110000, 6'b110001, 6'b110010, 6'b110011,
                6'b110100, 6'b110101, 6'b110110, 6'b110111:
                    ew_res = as_y[63:0];
                default: ;
            endcase
        end
    end

    // ------------------------------------------------------------------
    // Multiplies and divides
    // ------------------------------------------------------------------
    // The operands, extended so that a 64-bit MUL (or DIV) gives the
    // element's answer: below SEW 64, a product fits in 64 bits, its high
    // half above SEW; at 64, MULH* give the high half (and vsmul needs
    // both halves: MULH first, then MUL).
    always_comb begin
        logic [63:0] ua_, ub_;
        ua_   = a;
        ub_   = b & umax;
        md_op = MD_MUL;
        md_a  = sa_q;
        md_b  = sb_q;
        if (!opm) begin
            // vsmul
            md_op = s64 && fstep == 2'd0 ? MD_MULH : MD_MUL;
        end else if (f6[5:2] == 4'b1000) begin
            md_op = f6[1:0] == 2'b00 ? MD_DIVU : f6[1:0] == 2'b01 ? MD_DIV : f6[1:0] == 2'b10 ? MD_REMU : MD_REM;
            md_a  = f6[0] ? sa_q : ua_;
            md_b  = f6[0] ? sb_q : ub_;
        end else if (f6[5:2] == 4'b1001) begin
            case (f6[1:0])
                2'b00:   begin md_op = MD_MULHU;  md_a = ua_;   md_b = ub_; end
                2'b01:   begin md_op = MD_MUL; end
                2'b10:   begin md_op = MD_MULHSU; md_a = sa_q;  md_b = ub_; end
                default: begin md_op = MD_MULH; end
            endcase
        end else begin
            // vmadd, vnmsub multiply vd; vmacc, vnmsac vs2 (e64).
            md_a = f6[2] ? a : dv;
            md_b = b;
        end
    end
    // The element's result, from the product (or quotient) in hand.
    // Uses its own 66-bit add/sub so muldiv's late result stays off V_EX's adder.
    logic [63:0] md_res;
    logic        md_sat;
    always_comb begin
        logic [127:0] p;
        logic [65:0]  kept, md_a0, md_b0, md_sum;
        logic         half, rest, md_sub, md_cin;
        p = s64 ? {t0, md_result} : {{64{md_result[63]}}, md_result};
        case (sewb)
            2'd0: begin kept = 66'($signed(p) >>> 7);  half = p[6];  rest = p[5:0] != '0;  end
            2'd1: begin kept = 66'($signed(p) >>> 15); half = p[14]; rest = p[13:0] != '0; end
            2'd2: begin kept = 66'($signed(p) >>> 31); half = p[30]; rest = p[29:0] != '0; end
            default: begin kept = 66'($signed(p) >>> 63); half = p[62]; rest = p[61:0] != '0; end
        endcase
        md_a0  = !opm ? kept : {2'b0, f6[2] ? dv : a};
        md_b0  = !opm ? 66'd0 : {2'b0, md_result};
        md_sub = opm && f6[1];
        md_cin = !opm ? rnd_inc(vxrm_q, kept[0], half, rest) : 1'b0;
        md_sum = md_a0 + (md_sub ? ~md_b0 : md_b0) + {65'b0, md_sub ? !md_cin : md_cin};
        md_res = md_result;
        md_sat = 1'b0;
        if (!opm) begin
            // vsmul: (a * b) >> (SEW - 1), rounded; only -1 * -1 saturates.
            if (!md_sum[65] && (md_sum[64:0] & hi_s) != '0) begin
                md_sat = 1'b1;
                md_res = smax;
            end else begin
                md_res = md_sum[63:0];
            end
        end else if (f6[5:3] == 3'b101) begin
            md_res = md_sum[63:0];
        end
    end

    // ------------------------------------------------------------------
    // FP: what the FPU is asked for, step by step
    // ------------------------------------------------------------------
    // Most operations are one step. The widening ones convert their
    // single operands to double first (step 0: vs2's, unless .w; step 1:
    // vs1's or the scalar), then operate (step 2); vfwred* converts
    // vs2's element (step 1), then adds. Single-width ones start at step 2.
    wire [63:0] fa_box = box(cfg.abp, a);
    wire [63:0] fb_box = box(sewb, b);
    wire [63:0] fd_box = box(cfg.dbp, dv);
    wire        fwiden = opf && f6[5:4] == 2'b11 && cfg.kind == VK_FP;
    logic       fp_local;       // computed here, no FPU
    always_comb begin
        logic [2:0] cop;
        logic       neg_p, neg_a;
        cop      = rs1[2:0];
        neg_p    = f6[0];
        neg_a    = f6[1] ^ f6[0];
        fp_op    = FP_ADD;
        fp_fmt   = fmt_of(sewb);
        fp_sfmt  = fmt_of(sewb);
        fp_rm    = frm_q;
        fp_f3    = '0;
        fp_neg   = '0;
        fp_ity   = '0;
        fp_a     = fa_box;
        fp_b     = fb_box;
        fp_c     = fd_box;
        fp_local = 1'b0;
        if (cfg.kind == VK_FRED) begin
            if (f6[5:4] == 2'b11 && fstep == 2'd1) begin
                fp_op   = FP_F2F;
                fp_fmt  = FMT_D;
                fp_sfmt = FMT_S;
            end else begin
                fp_a   = box(cfg.wbp, acc);
                fp_b   = f6[5:4] == 2'b11 ? t0 : fa_box;
                fp_fmt = fmt_of(cfg.wbp);
                if (f6[2]) begin
                    fp_op = FP_MINMAX;
                    fp_f3 = {2'b0, f6[1]};
                end
            end
        end else if (fwiden && fstep != 2'd2) begin
            fp_op   = FP_F2F;
            fp_fmt  = FMT_D;
            fp_sfmt = FMT_S;
            fp_a    = fstep == 2'd0 ? fa_box : fb_box;
        end else if (fwiden) begin
            fp_fmt = FMT_D;
            fp_a   = t0;
            fp_b   = t1;
            case (f6)
                6'b110010, 6'b110110: fp_neg = 2'b01;
                6'b111000:            fp_op  = FP_MUL;
                6'b110000, 6'b110100: ;
                default: begin
                    fp_op  = FP_FMA;
                    fp_a   = t1;
                    fp_b   = t0;
                    fp_neg = {neg_p, neg_a};
                end
            endcase
        end else begin
            case (f6)
                6'b000000: ;
                6'b000010: fp_neg = 2'b01;
                6'b100111: begin fp_neg = 2'b01; fp_a = fb_box; fp_b = fa_box; end
                6'b000100: begin fp_op = FP_MINMAX; fp_f3 = 3'b000; end
                6'b000110: begin fp_op = FP_MINMAX; fp_f3 = 3'b001; end
                6'b001000, 6'b001001, 6'b001010: fp_local = 1'b1;
                6'b100000: fp_op = FP_DIV;
                6'b100001: begin fp_op = FP_DIV; fp_a = fb_box; fp_b = fa_box; end
                6'b100100: fp_op = FP_MUL;
                6'b101000, 6'b101001, 6'b101010, 6'b101011: begin
                    // vfmadd, vfnmadd, vfmsub, vfnmsub: vd is a factor
                    fp_op = FP_FMA; fp_a = fb_box; fp_b = fd_box; fp_c = fa_box; fp_neg = {neg_p, neg_a};
                end
                6'b101100, 6'b101101, 6'b101110, 6'b101111: begin
                    // vfmacc, vfnmacc, vfmsac, vfnmsac: vd is the addend
                    fp_op = FP_FMA; fp_a = fb_box; fp_b = fa_box; fp_c = fd_box; fp_neg = {neg_p, neg_a};
                end
                6'b011000: begin fp_op = FP_CMP; fp_f3 = 3'b010; end    // eq
                6'b011100: begin fp_op = FP_CMP; fp_f3 = 3'b010; end    // ne
                6'b011001: begin fp_op = FP_CMP; fp_f3 = 3'b000; end    // le
                6'b011011: begin fp_op = FP_CMP; fp_f3 = 3'b001; end    // lt
                6'b011101: begin fp_op = FP_CMP; fp_f3 = 3'b001; fp_a = fb_box; fp_b = fa_box; end
                6'b011111: begin fp_op = FP_CMP; fp_f3 = 3'b000; fp_a = fb_box; fp_b = fa_box; end
                6'b010011:
                    case (rs1)
                        5'b00000: fp_op = FP_SQRT;
                        5'b10000: fp_op = FP_CLASS;
                        default:  fp_local = 1'b1;          // the estimates
                    endcase
                6'b010010: begin
                    // The conversions. op 6 and 7 truncate; integers go in
                    // as 64 bits (or 32, W and WU), extended to their
                    // signedness.
                    fp_ity = {s64 || rs1[3] || (rs1[4] && sewb == 2'd2 && (cop == 3'd2 || cop == 3'd3)),
                              !cop[0]};
                    if (cop >= 3'd6) fp_rm = RTZ;
                    if (cop == 3'd2 || cop == 3'd3) begin
                        fp_op = FP_I2F;
                        fp_a  = cop[0] ? sx(a, cfg.abp) : a;
                        // narrowing from 64-bit integers to singles
                        if (rs1[4]) fp_fmt = FMT_S;
                        else if (rs1[3]) fp_fmt = fmt_of(cfg.wbp);
                    end else if (cop == 3'd4 || cop == 3'd5) begin
                        fp_op   = FP_F2F;
                        fp_fmt  = fmt_of(cfg.wbp);
                        fp_sfmt = fmt_of(cfg.abp);
                        if (cop == 3'd5) fp_rm = RTZ;       // round to odd: truncate, then jam
                    end else begin
                        fp_op   = FP_F2I;
                        fp_fmt  = fmt_of(cfg.abp);
                        // narrowing to 16 bits goes through 32
                        if (rs1[4]) fp_ity[1] = 1'b0;
                    end
                end
                default: fp_local = 1'b1;   // merges and moves (VK_EW) never get here
            endcase
        end
    end

    // The element's result from what the FPU gave (or computed here).
    logic [63:0] fp_res;
    logic        fp_rbit;
    logic [4:0]  fp_fl;
    always_comb begin
        logic [63:0] sign, r;
        logic [68:0] est;
        logic [63:0] v32;
        sign    = 64'd1 << (sewbits - 7'd1);
        fp_res  = fp_result;
        fp_rbit = fp_result[0];
        fp_fl   = fp_flags;
        est     = estimate(rs1[0], s64, frm_q, a);
        v32     = sx(fp_result, 2'd2);
        r       = fp_result;
        if (fp_local) begin
            fp_fl = '0;
            case (f6)
                6'b001000: fp_res = (a & ~sign) | (b & sign);
                6'b001001: fp_res = (a & ~sign) | (~b & sign);
                6'b001010: fp_res = a ^ (b & sign);
                default: begin
                    fp_res = est[63:0];
                    fp_fl  = est[68:64];
                end
            endcase
        end else if (f6 == 6'b011100) begin
            fp_rbit = !fp_result[0];
        end else if (f6 == 6'b010010 && rs1[4] && rs1[2:0] == 3'd5) begin
            // Round to odd: a 1 jammed into anything inexact but a NaN.
            if ((fp_flags & NX) != '0 && !(r[30:23] == 8'hFF && r[22:0] != '0)) fp_res = r | 64'd1;
        end else if (f6 == 6'b010010 && rs1[4] && sewb == 2'd1 && (rs1[2:0] == 3'd0 || rs1[2:0] == 3'd1
                                                                 || rs1[2:0] >= 3'd6)) begin
            // To a 16-bit integer: through 32 bits, then saturated, where
            // saturating raises NV alone.
            if (rs1[0]) begin
                if ($signed(v32) > 64'sh7FFF)        begin fp_res = 64'h7FFF; fp_fl = NV; end
                else if ($signed(v32) < -64'sh8000) begin fp_res = 64'h8000; fp_fl = NV; end
            end else if (fp_result[31:0] > 32'hFFFF) begin
                fp_res = 64'hFFFF;
                fp_fl  = NV;
            end
        end
    end

    // ------------------------------------------------------------------
    // Bursts: unit-stride accesses of one field, a doubleword at a time
    // ------------------------------------------------------------------
    // The group's bytes [b_lo, b_hi) are the ones from vstart to the end
    // (vl, a whole register's count, a mask's bytes). Doubleword wd of the
    // group is register word {rd, 0} + wd, and its bytes [ws, we) of that
    // run are one access at x[rs1] + 8 wd + ws: a load writes the active
    // elements among them (all of them, unmasked), a store writes them all
    // (a masked store is never a burst). Reading an inactive element's
    // bytes is harmless: MEM makes a burst's access only to RAM, where a
    // read has no effect. Anything MEM will not do as one access (a fault
    // of any kind, a device, a page crossing) it hands back (mretry), and
    // that doubleword's elements run one at a time as any other access's
    // do, which finds the faulting element exactly; then the burst goes on.
    // An access that succeeds whole leaves every element of it as an
    // access of the element alone would: the same page, and PMP's deciding
    // entry for the run decides each part of it too.
    //
    // V_BURST offers a doubleword a cycle (q_*) and keeps those MEM has
    // taken and not answered in a ring (bf_*, oldest at bf_hd), from which
    // a load's answer is written. A retry is for the oldest; MEM drops the
    // rest it holds, none of which it has made.
    logic [7:0]  rp_end;        // a replay ends at this element
    logic        q_v, q_same;   // the doubleword offered
    logic [4:0]  q_wd;
    logic [2:0]  q_ws;
    logic [7:0]  q_by;
    logic [3:0]  q_size;
    logic        have_prev, c_prev;     // a doubleword offered since the burst (re)started; its page carry
    logic [2:0]  bf_hd, bf_tl;
    logic [3:0]  bf_n;
    logic [4:0]  bf_wd [8];
    logic [2:0]  bf_ws [8];
    logic [7:0]  bf_by [8];
    wire  [9:0]  b_lo = {3'b0, vstart_q} << cfg.dbp;
    wire  [9:0]  b_hi = {2'b0, cfg.last} << cfg.dbp;
    wire  [9:0]  wb   = {2'b0, wd, 3'b000};
    wire         w_done = wb >= b_hi;
    wire  [3:0]  ws = b_lo <= wb ? 4'd0 : b_lo >= wb + 10'd8 ? 4'd8 : 4'(b_lo - wb);
    wire  [3:0]  we = b_hi >= wb + 10'd8 ? 4'd8 : b_hi <= wb ? 4'd0 : 4'(b_hi - wb);
    logic [7:0]  w_act;         // the doubleword's bytes that are active elements'
    always_comb
        case (cfg.dbp)
            2'd0:    w_act = v0[{wd[3:0], 3'b000} +: 8];
            2'd1:    for (int k = 0; k < 8; k++) w_act[k] = v0[{1'b0, wd[3:0], 2'(k >> 1)}];
            2'd2:    for (int k = 0; k < 8; k++) w_act[k] = v0[{2'b0, wd[3:0], 1'(k >> 2)}];
            default: w_act = {8{v0[{3'b0, wd[3:0]}]}};
        endcase
    logic [7:0]  w_rng;
    always_comb
        for (int k = 0; k < 8; k++) w_rng[k] = 4'(k) >= ws && 4'(k) < we;
    wire  [7:0]  w_bytes = w_rng & (cfg.act ? w_act : 8'hFF);
    // The page the doubleword is on, against x[rs1]'s: offsets are under
    // 4 KiB, so it is x[rs1]'s page or the next.
    /* verilator lint_off UNUSEDSIGNAL */
    wire  [12:0] c_sum   = {1'b0, x1[11:0]} + 13'(wb) + 13'(ws);
    /* verilator lint_on UNUSEDSIGNAL */
    // The oldest doubleword taken, where its answer goes.
    wire  [5:0]  h_reg   = {rd, 1'b0} + {1'b0, bf_wd[bf_hd]};
    logic [63:0] h_bmask;
    always_comb
        for (int k = 0; k < 8; k++) h_bmask[8*k +: 8] = {8{bf_by[bf_hd][k]}};
    wire  [9:0]  h_wb    = {2'b0, bf_wd[bf_hd], 3'b000};
    wire         bf_push = mreq && mack && st == V_BURST;
    wire         bf_pop  = st == V_BURST && (mdone || mpass);

    // ------------------------------------------------------------------
    // The word path: a doubleword of elements a cycle (rtl/vsimd.sv)
    // ------------------------------------------------------------------
    // V_SW reads the operands' doubleword sd each cycle into S0 (s_*),
    // which vsimd takes; its result comes out four cycles later with what
    // S0 knew of it (m4_*), and is written then. Destination doubleword sd
    // takes source doubleword sd, or half of sd / 2 (widening), or for the
    // mask operations mask bits 64 sd up. Results land in the order the
    // reads were made, and no overlap the spec allows has a read wanting
    // a result written after it: a doubleword reads its own destination
    // (if at all) before writing it, a mask result goes to mask bits no
    // later doubleword's elements are read from, and a widening
    // destination over its source's top half reaches that half only after
    // reading it (this is element order's argument, a doubleword at a
    // time).
    wire        sw_wide = cfg.sw == SW_WMUL || cfg.sw == SW_WMACC;
    wire        sw_mask = cfg.sw inside {SW_MANDN, SW_MAND, SW_MOR, SW_MXOR, SW_MORN, SW_MNAND,
                                         SW_MNOR, SW_MXNOR, SW_CNT};
    wire        sw_cmp  = cfg.sw inside {SW_SEQ, SW_SNE, SW_SLTU, SW_SLT, SW_SLEU, SW_SLE, SW_SGTU, SW_SGT};
    wire [1:0]  sw_db   = sw_wide ? sewb + 2'd1 : sewb;     // the destination's element width
    logic [4:0] sw_n;               // how many
    wire        sw_rd   = st == V_SW && sd < sw_n;          // a read this cycle
    assign      sw_src  = sw_wide ? sd >> 1 : sd;
    // The destination's lanes in doubleword sd that are active and below
    // vl (for a compare, the source's lanes, whose bits it writes).
    logic [7:0] sw_lv, sw_mb;
    always_comb begin
        logic [7:0] idx;
        sw_lv = '0;
        sw_mb = '0;
        idx   = '0;
        for (int k = 0; k < 8; k++)
            if (k < (8 >> sw_db)) begin
                idx      = ({3'b0, sd} << (3 - sw_db)) + 8'(k);
                sw_lv[k] = idx < vl_q && (!cfg.act || v0[idx[6:0]]);
                sw_mb[k] = v0[idx[6:0]];
            end
    end
    // S0, and what each stage after it knows of its doubleword.
    logic        s0_v;
    logic [63:0] s0_a, s0_b, s0_c;
    logic [7:0]  s0_mb;
    logic        s0_half;
    logic [4:0]  m_d [5];           // stages S0 to S4
    logic [7:0]  m_lv [5];
    logic [4:0]  m_v;
    always_ff @(posedge clk) begin
        s0_v    <= sw_rd && !kill;
        s0_a    <= ra_data;
        s0_b    <= cfg.bvec ? rb_data : rep(cfg.scalar, sewb);
        s0_c    <= rc_data;
        s0_mb   <= mk ? sw_mb : '1;     // vmv.v.* takes vs1 or the scalar everywhere
        s0_half <= sd[0];
        m_v     <= rst || kill ? '0 : {m_v[3:0], sw_rd};
        m_d[0]  <= sd;
        m_lv[0] <= sw_lv;
        for (int k = 1; k < 5; k++) begin
            m_d[k]  <= m_d[k - 1];
            m_lv[k] <= m_lv[k - 1];
        end
    end
    logic        sw_out;
    logic [63:0] sw_res;
    logic [7:0]  sw_fl;
    vsimd u_simd (
        .clk, .in(s0_v), .op(cfg.sw), .sewb, .sa(cfg.ssa), .sb(cfg.ssb), .half(s0_half),
        .a(s0_a), .b(s0_b), .c(s0_c), .mb(s0_mb),
        .out(sw_out), .res(sw_res), .fl(sw_fl)
    );
    wire        sw_w    = st == V_SW && sw_out && m_v[4];             // a result to write (or count)
    wire [4:0]  w4_d    = m_d[4];
    wire [7:0]  w4_lv   = m_lv[4];
    // Mask bits 64 sd up that are below vl (the mask operations).
    wire [7:0]  w4_base = {w4_d[1:0], 6'b0};
    logic [63:0] w4_vlm;
    always_comb
        for (int k = 0; k < 64; k++) w4_vlm[k] = 8'(w4_base + 8'(k)) < vl_q && w4_d < 5'd2;
    assign w4_cnt  = sw_res & w4_vlm & (cfg.act ? v0[64 * w4_d[0] +: 64] : '1);
    // A compare's bits: lane k of doubleword sd is element sd * n + k.
    wire [6:0]  w4_mpos = 7'(w4_d << (3 - sewb));
    logic [63:0] w4_lspread;
    always_comb
        for (int k = 0; k < 8; k++)
            case (sw_db)
                2'd0:    w4_lspread[8 * k +: 8] = {8{w4_lv[k]}};
                2'd1:    w4_lspread[8 * k +: 8] = {8{w4_lv[k >> 1]}};
                2'd2:    w4_lspread[8 * k +: 8] = {8{w4_lv[k >> 2]}};
                default: w4_lspread[8 * k +: 8] = {8{w4_lv[0]}};
            endcase

    // ------------------------------------------------------------------
    // Sequencing
    // ------------------------------------------------------------------
    wire        act_i  = !cfg.act || v0[i[6:0]];
    // A unit-stride or strided access walks its address from element 0.
    wire        walk   = cfg.kind == VK_MEM && !cfg.indexed;
    wire        mem_skip = cfg.kind == VK_MEM && {1'b0, vstart_q} > i;
    wire        gather_vv = cfg.am == AM_GATHER && cfg.bvec;

    // The write: an element at the result's width, or a mask bit.
    logic [63:0] wval;
    logic        wbitv;
    logic [7:0]  widx;
    always_comb begin
        logic [8:0]  l;
        logic [11:0] m;
        widx = cfg.wi == WI_OUT ? outp : cfg.wi == WI_ZERO ? 8'd0 : i;
        l    = eloc(cfg.kind == VK_MEM ? freg : rd, widx, cfg.wbp);
        m    = mloc(rd, i);
        if (st == V_SW) begin
            if (sw_mask) begin
                w_addr = {rd, 1'b0} + {1'b0, w4_d};
                w_mask = w4_vlm;
                w_data = sw_res;
            end else if (sw_cmp) begin
                w_addr = {rd, w4_mpos[6]};
                w_mask = {56'b0, w4_lv} << w4_mpos[5:0];
                w_data = {56'b0, sw_fl & w4_lv} << w4_mpos[5:0];
            end else begin
                w_addr = {rd, 1'b0} + {1'b0, w4_d};
                w_mask = w4_lspread;
                w_data = sw_res;
            end
        end else if (st == V_BURST) begin
            // A burst's load: the oldest doubleword's bytes, where they go.
            w_addr = h_reg;
            w_mask = h_bmask;
            w_data = mrdata << {bf_ws[bf_hd], 3'b000};
        end else if (cfg.wbit) begin
            w_addr = m[11:6];
            w_mask = 64'd1 << m[5:0];
            w_data = {64{wbitv}};
        end else begin
            w_addr = l[8:3];
            w_mask = emask(cfg.wbp) << {l[2:0], 3'b000};
            w_data = wval << {l[2:0], 3'b000};
        end
    end

    // What V_EX writes, and whether it waits for a unit.
    wire ex_md = cfg.kind == VK_MD;
    wire ex_fp = (cfg.kind == VK_FP && !fp_local) || cfg.kind == VK_FRED;

    always_comb begin
        w_en     = 1'b0;
        wval     = ew_res;
        wbitv    = ew_bit;
        md_start = 1'b0;
        fp_start = 1'b0;
        md_own   = 1'b0;
        case (st)
            V_EX: begin
                if (ex_md) begin
                    md_start = units_free;
                    md_own   = units_free;
                end else if (ex_fp) begin
                    fp_start = units_free;
                end else if (cfg.kind == VK_FP) begin
                    w_en  = 1'b1;
                    wval  = fp_res;
                end else if (cfg.kind == VK_EW) begin
                    w_en = ew_wr && !(fx_op && !fx_s2);
                end
            end
            V_UNIT: begin
                if (ex_md) begin
                    md_own = 1'b1;
                    if (md_done && !(s64 && !opm && f6 == 6'b100111 && fstep == 2'd0)) begin
                        w_en = 1'b1;
                        wval = md_res;
                    end
                end else if (fp_done && cfg.kind == VK_FP && (!fwiden || fstep == 2'd2)) begin
                    w_en  = 1'b1;
                    wval  = fp_res;
                    wbitv = fp_rbit;
                end
            end
            V_LDW: begin
                w_en = !cfg.store;
                wval = ld_q;
            end
            V_BURST: w_en = mdone && !cfg.store;
            V_SW:    w_en = sw_w && cfg.sw != SW_CNT;
            V_END: begin
                // A reduction's result, when there were elements.
                w_en = (cfg.kind == VK_RED || cfg.kind == VK_FRED) && vl_q != '0;
                wval = acc;
            end
            default: ;
        endcase
    end

    // An integer reduction's step (sum and min/max use the shared 66-bit adder).
    logic [63:0] red_next;
    always_comb begin
        case (f6[2:0])
            3'b000:  red_next = as_y[63:0];
            3'b001:  red_next = acc & a;
            3'b010:  red_next = acc | a;
            3'b011:  red_next = acc ^ a;
            default: red_next = as_y[65] ? a : acc;
        endcase
        if (!opm) red_next = as_y[63:0];                    // vwredsum(u)
    end

    // Element access to MEM.
    assign mreq   = st == V_MREQ || (st == V_BURST && q_v && !bf_n[3] && !mretry);
    assign maddr  = faddr;
    assign msize  = st == V_BURST ? q_size : 4'd1 << cfg.dbp;
    assign mword  = st == V_BURST;
    assign msame  = q_same;
    assign mwdata = dv;
    assign elem   = i[6:0];
    assign mcut   = cfg.ffirst && i != 8'd0 && st != V_BURST;
    assign ff     = cfg.ffirst;

    // The end.
    assign done      = st == V_DONE;
    logic  ill_q;
    assign ill       = ill_q;
    assign set_vl    = cfg.kind == VK_VSET || cut;
    assign set_vtype = cfg.kind == VK_VSET;
    logic [7:0] nvl_q, nvt_q;
    logic       nvill_q;
    assign new_vl    = nvl_q;
    assign new_vtype = nvt_q;
    assign new_vill  = nvill_q;
    assign sat       = sat_q;
    assign fflags    = fl_q;
    assign fp_used   = opv && opf;
    logic [63:0] xv_q;
    assign xval      = xv_q;
    assign fval      = box(sewb, a);
    assign wx        = cfg.kind == VK_VSET || cfg.kind == VK_CNT || (cfg.kind == VK_MV0 && !opf);
    assign wf        = cfg.kind == VK_MV0 && opf;

    always_ff @(posedge clk) begin
        if (rst || kill) begin
            st <= V_IDLE;
        end else begin
            case (st)
                V_IDLE: if (start) begin
                    ins      <= insn;
                    x1       <= xs1;
                    x2       <= xs2;
                    f1       <= fs1;
                    vstart_q <= vstart;
                    vl_q     <= vl;
                    vill_q   <= vill;
                    vtype_q  <= vtype;
                    vxrm_q   <= vxrm;
                    frm_q    <= frm;
                    fs_off_q <= fs_off;
                    vs_off_q <= vs_off;
                    st       <= V_DEC;
                end
                V_DEC: begin
                    cfg     <= dc;
                    ill_q   <= d_ill || vs_off_q;
                    nvl_q   <= d_vl;
                    nvt_q   <= d_vtype;
                    nvill_q <= d_vbad;
                    xv_q    <= {56'b0, d_vl};
                    i       <= dc.first;
                    j       <= '0;
                    cnt     <= '0;
                    outp    <= '0;
                    found   <= 1'b0;
                    sat_q   <= 1'b0;
                    fl_q    <= '0;
                    cut     <= 1'b0;
                    eaddr   <= x1;
                    freg    <= rd;
                    wd      <= 5'(({3'b0, vstart_q} << dc.dbp) >> 3);
                    q_v     <= 1'b0;
                    sd      <= '0;
                    // The word path's doublewords: of the destination, or
                    // of the source for a compare, or of mask bits.
                    sw_n    <= dc.sw inside {SW_MANDN, SW_MAND, SW_MOR, SW_MXOR, SW_MORN, SW_MNAND,
                                             SW_MNOR, SW_MXNOR, SW_CNT}
                               ? 5'((vl_q + 8'd63) >> 6)
                               : 5'((({3'b0, vl_q} << (dc.sw == SW_WMUL || dc.sw == SW_WMACC ? sewb + 2'd1 : sewb))
                                     + 11'd7) >> 3);
                    have_prev <= 1'b0;
                    bf_hd   <= '0;
                    bf_tl   <= '0;
                    bf_n    <= '0;
                    acc     <= '0;
                    if (d_ill || vs_off_q || dc.kind == VK_VSET) st <= V_DONE;
                    else if (dc.kind == VK_MV0) st <= V_RD;
                    else if (dc.kind == VK_RED || dc.kind == VK_FRED) st <= V_INIT;
                    else if (dc.burst) st <= V_BURST;
                    else if (dc.sw != SW_NONE) st <= V_SW;
                    else st <= V_NEXT;
                end
                V_INIT: begin
                    // A reduction starts from vs1[0].
                    acc <= rb_el;
                    st  <= V_NEXT;
                end
                V_NEXT:
                    if (i >= cfg.last) begin
                        st <= V_END;
                    end else if (cfg.burst && i >= rp_end) begin
                        // The doubleword replayed: on with the burst, from
                        // a fresh translation.
                        have_prev <= 1'b0;
                        st        <= V_BURST;
                    end else if (mem_skip || !act_i) begin
                        i <= i + 8'd1;
                        if (walk) eaddr <= eaddr + cfg.seg;
                    end else begin
                        st <= gather_vv ? V_GA : V_RD;
                    end
                V_GA: begin
                    gidx  <= rb_el[7:0];
                    g_oob <= rb_el[63:8] != 56'd0 || rb_el[7:0] >= vlmax;
                    st    <= V_RD;
                end
                V_RD: begin
                    fx_s2 <= 1'b0;
                    a     <= ra_el;
                    // A widening FP op's vs2 as step 2 takes it: already
                    // wide in the .w forms, which skip converting it.
                    t0    <= ra_el;
                    b     <= cfg.bvec ? rb_el : cfg.scalar & emask(sewb);
                    sa_q  <= sx(ra_el, sewb);
                    sb_q  <= sx(cfg.bvec ? rb_el : cfg.scalar, sewb);
                    sa2_q <= sx(ra_el, sewb + 2'd1);
                    dv    <= rc_el;
                    c0    <= v0[i[6:0]];
                    ma    <= ra_bit;
                    mb    <= rb_bit;
                    fstep <= fwiden ? (cfg.abp == 2'd3 ? 2'd1 : 2'd0)
                           : cfg.kind == VK_FRED && f6[5:4] == 2'b11 ? 2'd1
                           : cfg.kind == VK_MD ? 2'd0 : 2'd2;
                    if (cfg.kind == VK_MEM) begin
                        if (j == 4'd0) faddr <= cfg.indexed ? x1 + ra_el : eaddr;
                        st <= V_MREQ;
                    end else if (cfg.kind == VK_MV0) begin
                        xv_q <= sx(ra_el, sewb);
                        st   <= V_DONE;
                    end else begin
                        st <= V_EX;
                    end
                end
                V_EX: begin
                    st <= V_NEXT;
                    case (cfg.kind)
                        VK_EW: if (fx_op && !fx_s2) begin
                            fx_s2 <= 1'b1;
                            kq    <= fx_kept;
                            hq    <= fx_half;
                            rq    <= fx_rest;
                            st    <= V_EX;
                        end else begin
                            if (ew_sat) sat_q <= 1'b1;
                            i <= i + 8'd1;
                            if (cfg.wi == WI_OUT && mb) outp <= outp + 8'd1;
                            if (opm && f6 == 6'b010100) begin
                                cnt <= cnt + {7'b0, ma};
                                if (ma) found <= 1'b1;
                            end
                        end
                        VK_CNT: begin
                            i <= i + 8'd1;
                            if (ma) begin
                                cnt   <= cnt + 8'd1;
                                found <= 1'b1;
                                if (!found) acc <= {56'b0, i};
                            end
                        end
                        VK_RED: begin
                            i   <= i + 8'd1;
                            acc <= red_next;
                        end
                        VK_FP:
                            if (fp_local) begin
                                fl_q <= fl_q | fp_fl;
                                i    <= i + 8'd1;
                            end else if (units_free) st <= V_UNIT;
                            else st <= V_EX;
                        default:  // VK_MD, VK_FRED
                            if (units_free) st <= V_UNIT;
                            else st <= V_EX;
                    endcase
                end
                V_UNIT:
                    if (ex_md && md_done) begin
                        if (s64 && !opm && fstep == 2'd0) begin
                            // vsmul at SEW 64: the high half, then the low.
                            t0    <= md_result;
                            fstep <= 2'd1;
                            st    <= V_EX;
                        end else begin
                            if (md_sat) sat_q <= 1'b1;
                            i  <= i + 8'd1;
                            st <= V_NEXT;
                        end
                    end else if (!ex_md && fp_done) begin
                        if (cfg.kind == VK_FRED && f6[5:4] == 2'b11 && fstep == 2'd1) begin
                            fl_q  <= fl_q | fp_flags;
                            t0    <= fp_result;
                            fstep <= 2'd2;
                            st    <= V_EX;
                        end else if (fwiden && fstep != 2'd2) begin
                            fl_q  <= fl_q | fp_flags;
                            if (fstep == 2'd0) t0 <= fp_result;
                            else               t1 <= fp_result;
                            fstep <= fstep + 2'd1;
                            st    <= V_EX;
                        end else begin
                            if (cfg.kind == VK_FRED) begin
                                fl_q <= fl_q | fp_flags;
                                acc  <= fp_result & emask(cfg.wbp);
                            end else begin
                                fl_q <= fl_q | fp_fl;
                            end
                            i  <= i + 8'd1;
                            st <= V_NEXT;
                        end
                    end
                V_MREQ: st <= V_MWAIT;
                V_MWAIT:
                    if (msoft) begin
                        // Fault-only-first past element 0: vl is cut here.
                        cut   <= 1'b1;
                        nvl_q <= i;
                        st    <= V_DONE;
                    end else if (mdone) begin
                        ld_q <= mrdata & emask(cfg.dbp);
                        st   <= V_LDW;
                    end
                V_LDW: begin
                    // The field's done (a load writes it now): on to the
                    // next field, or the next element (or doubleword).
                    if (j + 4'd1 < cfg.fields) begin
                        j     <= j + 4'd1;
                        freg  <= freg + 5'(cfg.fregs);
                        faddr <= faddr + 64'(cfg.fstep);
                        st    <= V_RD;
                    end else begin
                        j    <= '0;
                        freg <= rd;
                        i    <= i + 8'd1;
                        if (walk) eaddr <= eaddr + cfg.seg;
                        st   <= V_NEXT;
                    end
                end
                V_SW: begin
                    if (sw_rd) sd <= sd + 5'd1;
                    if (sw_w) begin
                        if ((sw_fl & w4_lv) != '0 && cfg.sw inside {SW_SADDU, SW_SADD, SW_SSUBU, SW_SSUB})
                            sat_q <= 1'b1;
                        if (cfg.sw == SW_CNT) begin
                            cnt <= cnt + {1'b0, cpop_out};
                            if (!found && w4_cnt != '0) begin
                                found <= 1'b1;
                                acc   <= {56'b0, w4_base + {1'b0, clz_out}};
                            end
                        end
                    end
                    if (!sw_rd && m_v == '0) st <= V_END;
                end
                V_BURST:
                    if (mretry) begin
                        // MEM would not make the oldest one: its elements,
                        // one at a time. MEM drops those it took after it,
                        // which are offered again after.
                        i      <= 8'(h_wb >> cfg.dbp);
                        eaddr  <= x1 + 64'(h_wb);
                        rp_end <= 8'((h_wb + 10'd8) >> cfg.dbp);
                        wd     <= bf_wd[bf_hd] + 5'd1;
                        q_v    <= 1'b0;
                        bf_hd  <= '0;
                        bf_tl  <= '0;
                        bf_n   <= '0;
                        st     <= V_NEXT;
                    end else begin
                        if (bf_push) begin
                            bf_wd[bf_tl] <= q_wd;
                            bf_ws[bf_tl] <= q_ws;
                            bf_by[bf_tl] <= q_by;
                            bf_tl        <= bf_tl + 3'd1;
                        end
                        if (bf_pop) bf_hd <= bf_hd + 3'd1;
                        bf_n <= bf_n + {3'b0, bf_push} - {3'b0, bf_pop};
                        // The next doubleword to offer.
                        if (!q_v || bf_push) begin
                            if (w_done) begin
                                q_v <= 1'b0;
                            end else if (w_bytes == '0) begin
                                q_v <= 1'b0;
                                wd  <= wd + 5'd1;
                            end else begin
                                q_v       <= 1'b1;
                                q_wd      <= wd;
                                q_ws      <= ws[2:0];
                                q_by      <= w_bytes;
                                q_size    <= we - ws;
                                q_same    <= have_prev && c_prev == c_sum[12];
                                faddr     <= x1 + 64'(wb) + 64'(ws);
                                dv        <= rc_data >> {ws[2:0], 3'b000};
                                have_prev <= 1'b1;
                                c_prev    <= c_sum[12];
                                wd        <= wd + 5'd1;
                            end
                        end
                        if (!q_v && w_done && bf_n == '0 && !mbusy) st <= V_END;
                    end
                V_END: begin
                    if (cfg.kind == VK_CNT) xv_q <= rs1[0] ? (found ? acc : '1) : {56'b0, cnt};
                    st <= V_DONE;
                end
                default: st <= V_IDLE;      // V_DONE: MEM retires the step
            endcase
        end
    end

endmodule
