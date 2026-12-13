// The floating-point unit for F, D, Zfa and Zfhmin: IEEE 754 binary32 and
// binary64 arithmetic, and binary16 as far as Zfhmin goes (conversions and
// moves), with RISC-V's choices (canonical NaNs, no payload propagation, tininess
// detected after rounding, NaN-boxed single and half precision in the
// 64-bit f registers). Spike's softfloat is the reference it runs in lockstep with,
// so where IEEE leaves a choice this makes softfloat's.
//
// One operation at a time: `start` (one cycle) latches the operation and
// its operands, and `done` rises for one cycle when `result` and `flags`
// (fflags' NV DZ OF UF NX) are ready. They hold until the next start.
// `kill` abandons the operation in flight (the core's pipeline flushed the
// instruction that started it) and leaves the unit idle at once.
//
//   PREP   unpack the operands; finish everything that needs no rounding
//          (sign injection, min/max, compares, classify, moves, float to
//          integer) and every special case (NaN, infinity, zero)
//   MUL    the significands' product, exactly (53 x 53 bits)
//   ADD    the addend aligned to it and added, exactly but for a sticky
//          bit (the sum, then its magnitude), and normalized
//   ITER   divide or square root, a quotient or root bit per cycle (57)
//   ROUND  round and pack: the one rounding path every result shares
//   DONE
//
// So an add, multiply or FMA takes 5 cycles from start to done, a
// conversion that rounds 3, the rest 2, and divide and square root 60.
//
// Single and half precision go through the same datapath as double: a
// significand is the top 24 (or 11) bits of the 53, and it is rounded
// once, at the end, to its own precision and exponent range. Everything before ROUND is
// exact (a sticky bit stands for whatever was shifted away), so that
// rounding is the only one.

module fpu
    import core_pkg::*;
(
    input  logic        clk,
    input  logic        rst,
    input  logic        start,
    input  logic        kill,
    input  fpu_op_t     op,
    input  logic [1:0]  fmt,        // FMT_S, FMT_D or FMT_H (for F2F: the destination)
    input  logic [1:0]  sfmt,       // F2F's source format
    input  logic [4:0]  idx,        // FLI's constant (the rs1 field)
    input  logic [2:0]  rm,         // already resolved: 0 RNE .. 4 RMM
    input  logic [2:0]  funct3,     // SGNJ's, MINMAX's and CMP's selector (Zfa's too)
    input  logic [1:0]  neg,        // {negate the product, negate the addend}
    input  logic [1:0]  ity,        // conversions' integer: W, WU, L, LU; ROUND: bit 0 is NX
    input  logic [63:0] a,          // f[rs1], or x[rs1] for I2F and MV_FX
    input  logic [63:0] b,          // f[rs2]
    input  logic [63:0] c,          // f[rs3]
    output logic        done,
    output logic [63:0] result,
    output logic [4:0]  flags
);

    localparam logic [2:0] RNE = 3'd0, RTZ = 3'd1, RDN = 3'd2, RUP = 3'd3, RMM = 3'd4;
    localparam logic [4:0] NV = 5'b10000, DZ = 5'b01000, OF = 5'b00100, UF = 5'b00010, NX = 5'b00001;

    // An operand unpacked: value = mant * 2^(exp - 52), mant's leading one
    // at bit 52 (subnormals normalized), for a finite nonzero value.
    typedef struct packed {
        logic                sign;
        logic                zero;
        logic                sub;       // a subnormal (for FCLASS)
        logic                inf;
        logic                nan;
        logic                snan;
        logic signed [13:0]  exp;
        logic [52:0]         mant;
    } fval_t;

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------
    // A narrower value must be NaN-boxed (the bits above it all ones);
    // anything else reads as the canonical NaN. Returns the value's own
    // bits, right-aligned.
    function automatic logic [63:0] unbox(logic [1:0] f, logic [63:0] v);
        case (f)
            FMT_D:   return v;
            FMT_S:   return v[63:32] == '1 ? {32'b0, v[31:0]} : 64'h7FC0_0000;
            default: return v[63:16] == '1 ? {48'b0, v[15:0]} : 64'h7E00;
        endcase
    endfunction

    function automatic logic [63:0] box(logic [1:0] f, logic [63:0] v);
        case (f)
            FMT_D:   return v;
            FMT_S:   return {32'hFFFF_FFFF, v[31:0]};
            default: return {48'hFFFF_FFFF_FFFF, v[15:0]};
        endcase
    endfunction

    function automatic logic [63:0] canon_nan(logic [1:0] f);
        return box(f, f == FMT_D ? 64'h7FF8_0000_0000_0000 : f == FMT_S ? 64'h7FC0_0000 : 64'h7E00);
    endfunction
    function automatic logic [63:0] inf_of(logic [1:0] f, logic s);
        return box(f, f == FMT_D ? {s, 11'h7FF, 52'b0} : f == FMT_S ? {32'b0, s, 8'hFF, 23'b0}
                                                                    : {48'b0, s, 5'h1F, 10'b0});
    endfunction
    function automatic logic [63:0] zero_of(logic [1:0] f, logic s);
        return box(f, f == FMT_D ? {s, 63'b0} : f == FMT_S ? {32'b0, s, 31'b0} : {48'b0, s, 15'b0});
    endfunction
    // The value's sign bit replaced.
    /* verilator lint_off UNUSEDSIGNAL */
    function automatic logic [63:0] with_sign(logic [1:0] f, logic [63:0] r, logic s);
        return box(f, f == FMT_D ? {s, r[62:0]} : f == FMT_S ? {32'b0, s, r[30:0]} : {48'b0, s, r[14:0]});
    endfunction
    /* verilator lint_on UNUSEDSIGNAL */

    // Leading zeros (the width when all zero), as a tree seven levels deep
    // (see clz64 in rtl/alu.sv): neighbouring blocks of w bits join into
    // one whose count is the upper's, or w plus the lower's.
    function automatic logic [7:0] lzc128(logic [127:0] v);
        logic [6:0] n [128];
        logic       z [128];
        for (int i = 0; i < 128; i++) begin
            z[i] = !v[127 - i];
            n[i] = '0;
        end
        for (int w = 1; w < 128; w = w * 2)
            for (int i = 0; i < 128; i = i + 2 * w) begin
                n[i] = z[i] ? n[i + w] | 7'(w) : n[i];
                z[i] = z[i] && z[i + w];
            end
        return z[0] ? 8'd128 : {1'b0, n[0]};
    endfunction
    function automatic logic [6:0] lzc64(logic [63:0] v);
        return 7'(lzc128({v, 64'hFFFF_FFFF_FFFF_FFFF}));
    endfunction
    function automatic logic [6:0] lzc110(logic [109:0] v);
        return 7'(lzc128({v, 18'h3FFFF}));
    endfunction

    // Whether to round the magnitude up, given its last kept bit (lsb), the
    // first dropped one (guard) and whether any below it are set (sticky).
    function automatic logic round_up(logic [2:0] r, logic s, logic lsb, logic g, logic st);
        case (r)
            RNE:     return g && (st || lsb);
            RTZ:     return 1'b0;
            RDN:     return s && (g || st);
            RUP:     return !s && (g || st);
            RMM:     return g;
            default: return 1'b0;
        endcase
    endfunction

    function automatic fval_t unpack(logic [1:0] fm, logic [63:0] raw);
        fval_t       u;
        logic [63:0] r;
        logic [10:0] e;
        logic [51:0] f;
        logic        e_max, e_zero;
        logic [6:0]  lz;
        logic signed [13:0] bias;
        r    = unbox(fm, raw);
        u    = '0;
        case (fm)
            FMT_D: begin
                u.sign = r[63];
                e      = r[62:52];
                f      = r[51:0];
                e_max  = r[62:52] == '1;
                e_zero = r[62:52] == '0;
                bias   = 14'sd1023;
            end
            FMT_S: begin
                u.sign = r[31];
                e      = {3'b0, r[30:23]};
                f      = {r[22:0], 29'b0};
                e_max  = r[30:23] == '1;
                e_zero = r[30:23] == '0;
                bias   = 14'sd127;
            end
            default: begin
                u.sign = r[15];
                e      = {6'b0, r[14:10]};
                f      = {r[9:0], 42'b0};
                e_max  = r[14:10] == '1;
                e_zero = r[14:10] == '0;
                bias   = 14'sd15;
            end
        endcase
        if (e_max) begin
            u.inf  = f == '0;
            u.nan  = f != '0;
            u.snan = f != '0 && !f[51];
        end else if (e_zero) begin
            u.zero = f == '0;
            u.sub  = f != '0;
            lz     = lzc64({f, 12'b0});
            // 0.f * 2^emin, with f's leading one moved up to bit 52
            u.mant = 53'({1'b0, f} << (lz + 7'd1));
            u.exp  = 14'sd1 - bias - $signed({7'b0, lz}) - 14'sd1;
        end else begin
            u.mant = {1'b1, f};
            u.exp  = $signed({3'b0, e}) - bias;
        end
        return u;
    endfunction

    // Rounding sign * mant * 2^(exp - 63) (mant's leading one at bit 63, any
    // lower bits ORed into bit 0) to the format takes two steps, a cycle
    // each. The first shifts a value below the normal range down to emin's
    // scale (through the shared sticky right shifter), and decides tininess
    // on the value as it came. Returns {tiny, below emin, the exponent, the
    // shifted significand}.
    function automatic logic [79:0] denorm_pack(logic [1:0] fm, logic [2:0] r, logic s,
                                                logic signed [13:0] exp, logic [63:0] mant,
                                                logic [63:0] shifted_m);
        logic signed [13:0] emin, e;
        logic [63:0] m;
        logic        lsb_n, g_n, st_n, all_ones_n, tiny;
        case (fm)
            FMT_D:   emin = -14'sd1022;
            FMT_S:   emin = -14'sd126;
            default: emin = -14'sd14;
        endcase
        if (exp < emin) begin
            m = shifted_m;
            e = emin;
        end else begin
            m = mant;
            e = exp;
        end
        case (fm)
            FMT_D: begin
                lsb_n  = mant[11];
                g_n    = mant[10];
                st_n   = mant[9:0] != '0;
                all_ones_n = mant[63:11] == '1;
            end
            FMT_S: begin
                lsb_n  = mant[40];
                g_n    = mant[39];
                st_n   = mant[38:0] != '0;
                all_ones_n = mant[63:40] == '1;
            end
            default: begin
                lsb_n  = mant[53];
                g_n    = mant[52];
                st_n   = mant[51:0] != '0;
                all_ones_n = mant[63:53] == '1;
            end
        endcase
        // Tiny after rounding: below 2^emin even when rounded to the full
        // precision with an unbounded exponent (softfloat's
        // softfloat_tininess_afterRounding, RISC-V's choice).
        tiny = exp < emin - 14'sd1
            || (exp == emin - 14'sd1 && !(all_ones_n && round_up(r, s, lsb_n, g_n, st_n)));
        return {tiny, exp < emin, e, m};
    endfunction

    // The second rounds what denorm gave and packs it. Returns {flags, value}.
    function automatic logic [68:0] round_pack(logic [1:0] fm, logic [2:0] r, logic s,
                                               logic tiny, logic below,
                                               logic signed [13:0] e_in, logic [63:0] m);
        logic signed [13:0] emax, bias, e;
        logic [53:0] kept, sum;
        logic        g, st, inc, carry, normal, inexact, ovf, maxmag;
        logic [10:0] biased;
        logic [63:0] bits;
        logic [4:0]  fl;
        case (fm)
            FMT_D:   begin emax = 14'sd1023; bias = 14'sd1023; end
            FMT_S:   begin emax = 14'sd127;  bias = 14'sd127;  end
            default: begin emax = 14'sd15;   bias = 14'sd15;   end
        endcase
        e = e_in;
        case (fm)
            FMT_D: begin
                kept   = {1'b0, m[63:11]};
                g      = m[10];
                st     = m[9:0] != '0;
            end
            FMT_S: begin
                kept   = {30'b0, m[63:40]};
                g      = m[39];
                st     = m[38:0] != '0;
            end
            default: begin
                kept   = {43'b0, m[63:53]};
                g      = m[52];
                st     = m[51:0] != '0;
            end
        endcase
        inexact = g || st;
        inc     = round_up(r, s, kept[0], g, st);
        sum     = kept + {53'b0, inc};
        carry   = fm == FMT_D ? sum[53] : fm == FMT_S ? sum[24] : sum[11];
        if (carry) begin
            sum = sum >> 1;
            e   = e + 14'sd1;
        end
        normal = fm == FMT_D ? sum[52] : fm == FMT_S ? sum[23] : sum[10];
        biased = normal ? 11'(e + bias) : 11'd0;
        ovf    = e > emax;
        fl = '0;
        if (ovf) begin
            fl     = OF | NX;
            maxmag = r == RTZ || (r == RDN && !s) || (r == RUP && s);
            case (fm)
                FMT_D:   bits = maxmag ? {s, 11'h7FE, {52{1'b1}}} : {s, 11'h7FF, 52'b0};
                FMT_S:   bits = {32'b0, maxmag ? {s, 8'hFE, {23{1'b1}}} : {s, 8'hFF, 23'b0}};
                default: bits = {48'b0, maxmag ? {s, 5'h1E, {10{1'b1}}} : {s, 5'h1F, 10'b0}};
            endcase
        end else begin
            if (inexact) fl = fl | NX;
            if (below && tiny && inexact) fl = fl | UF;
            case (fm)
                FMT_D:   bits = {s, biased, sum[51:0]};
                FMT_S:   bits = {32'b0, s, biased[7:0], sum[22:0]};
                default: bits = {48'b0, s, biased[4:0], sum[9:0]};
            endcase
        end
        return {fl, box(fm, bits)};
    endfunction

    // ------------------------------------------------------------------
    // State
    // ------------------------------------------------------------------
    typedef enum logic [4:0] {
        F_IDLE, F_UNPACK, F_PREP, F_CVT, F_NORM, F_MUL, F_MUL2, F_MUL3, F_MUL4, F_MUL5, F_ALIGN, F_ADD, F_ADDNEG, F_ADDNORM,
        F_ITER, F_DENORM, F_ROUND, F_DONE
    } fstate_t;
    fstate_t state;

    fpu_op_t     op_q;
    logic [1:0]  fmt_q, sfmt_q;
    logic [4:0]  idx_q;
    logic [2:0]  rm_q;
    logic [2:0]  f3_q;
    logic [1:0]  neg_q, ity_q;
    logic [63:0] a_q, b_q, c_q;

    // FMA: the product's operands, then the product; the addend. The
    // product is twelve, of 24-bit slices of ma by 17-bit slices of mb,
    // each one DSP48's unsigned A by B with no adder in the fabric (as a
    // wider multiply would get); then they are summed two at a time, one
    // adder deep each cycle.
    logic [52:0]  ma, mb;
    logic [40:0]  pq [3][4];        // ma slice i times mb slice j
    logic [58:0]  pt0 [3];          // slices 0 and 1 of mb, for each slice of ma
    logic [43:0]  pt1 [3];          // ... and slices 2 and 3
    logic [78:0]  pr [3];           // all of mb, for each slice of ma
    logic [103:0] pp01;
    wire [71:0] ma_pad = {19'b0, ma};
    wire [67:0] mb_pad = {15'b0, mb};
    function automatic logic [23:0] ma_slice(int i);
        return ma_pad[24 * i +: 24];
    endfunction
    function automatic logic [16:0] mb_slice(int j);
        return mb_pad[17 * j +: 17];
    endfunction
    logic [105:0] prod;
    logic signed [13:0] pexp;       // the exponent of the product's bit 105
    logic         psign;
    logic [52:0]  cm;
    logic signed [13:0] cexp;
    logic         csign, cnone;     // no addend (a multiply, or a zero addend)

    // ADD's steps: the operands aligned, then their sum (its magnitude).
    logic [109:0] al_larger, al_lesser, sum_r;
    logic signed [13:0] al_exp;
    logic         al_sign, al_sub;

    // Float to integer and FROUND: the value shifted to 64 fraction bits.
    logic [63:0]  cv_int;           // its integer part
    logic         cv_g, cv_st, cv_big;

    // What DENORM and ROUND round: NORM first normalizes r_mant when it
    // may have leading zeros (an integer's magnitude); DENORM leaves the
    // result of its step in dn_*.
    logic         r_sign;
    logic signed [13:0] r_exp;
    logic [63:0]  r_mant;
    logic [4:0]   r_fl;             // flags raised before ROUND (FROUNDNX's NX)
    logic         dn_tiny, dn_below;
    logic signed [13:0] dn_exp;
    logic [63:0]  dn_mant;

    // Divide and square root.
    logic [5:0]   it_cnt;
    logic         is_sqrt;
    logic [54:0]  div_rem;
    logic [52:0]  div_d;
    logic [56:0]  quo;              // quotient or root bits
    logic [113:0] sq_x;             // the radicand, two bits at a time
    logic [63:0]  sq_rem;
    logic signed [13:0] it_exp;
    logic         it_sign;

    assign done = state == F_DONE;

    // ------------------------------------------------------------------
    // UNPACK, then PREP: everything that finishes there
    // ------------------------------------------------------------------
    fval_t ua, ub, uc;
    logic [63:0] ra, rb;
    // Only FCLASS asks whether a value is subnormal, and only of rs1.
    // FP_F2F unpacks rs1 in its source format (sfmt_q) into ua, avoiding a
    // fourth unpacker.
    /* verilator lint_off UNUSEDSIGNAL */
    always_ff @(posedge clk)
        if (state == F_UNPACK) begin
            ua <= unpack(op_q == FP_F2F ? sfmt_q : fmt_q, a_q);
            ub <= unpack(fmt_q, b_q);
            uc <= unpack(fmt_q, c_q);
        end
    assign ra  = unbox(fmt_q, a_q);
    assign rb  = unbox(fmt_q, b_q);
    wire [63:0] rz = op_q == FP_ADD ? rb : unbox(fmt_q, c_q);     // FMA's addend's bits
    /* verilator lint_on UNUSEDSIGNAL */

    // Ordering, on the values' own bits: magnitudes compare as integers.
    wire [62:0] mag_a   = fmt_q == FMT_D ? ra[62:0] : fmt_q == FMT_S ? {32'b0, ra[30:0]} : {48'b0, ra[14:0]};
    wire [62:0] mag_b   = fmt_q == FMT_D ? rb[62:0] : fmt_q == FMT_S ? {32'b0, rb[30:0]} : {48'b0, rb[14:0]};
    wire        any_nan = ua.nan || ub.nan;
    wire        both_z  = ua.zero && ub.zero;
    wire        eq_ab   = both_z || ra == rb;
    wire        lt_ab   = !both_z && (ua.sign != ub.sign ? ua.sign
                                      : ua.sign ? mag_a > mag_b : mag_a < mag_b);
    // For FMIN and FMAX, -0 is below +0.
    wire        lt_ab_m = both_z ? ua.sign && !ub.sign : lt_ab;
    wire        lt_ba_m = both_z ? ub.sign && !ua.sign : !lt_ab && !eq_ab;

    // FMA's operands: ADD is a * 1.0 + b, MUL has no addend.
    fval_t one;
    /* verilator lint_off UNUSEDSIGNAL */
    fval_t fx, fy, fz;
    /* verilator lint_on UNUSEDSIGNAL */
    always_comb begin
        one      = '0;
        one.mant = 53'h10_0000_0000_0000;
        fx = ua;
        fy = op_q == FP_ADD ? one : ub;
        fz = op_q == FP_ADD ? ub : uc;
    end
    wire has_z    = op_q != FP_MUL;
    wire fm_psign = fx.sign ^ fy.sign ^ neg_q[1];
    wire fm_zsign = fz.sign ^ neg_q[0];
    wire fm_snan  = fx.snan || fy.snan || (has_z && fz.snan);
    wire fm_nan   = fx.nan || fy.nan || (has_z && fz.nan);
    wire fm_pinv  = (fx.inf && fy.zero) || (fx.zero && fy.inf);
    wire fm_pinf  = fx.inf || fy.inf;
    wire fm_pzero = fx.zero || fy.zero;

    // ------------------------------------------------------------------
    // Shared shifters and normalizer across mutually exclusive states:
    //   - One 128-bit sticky right shifter (F_PREP cv_y / FCVTMOD, F_ALIGN, F_DENORM)
    //   - One 110-bit LZC and left shifter (F_NORM, F_ADDNORM, F_PREP FCVTMOD)
    // ------------------------------------------------------------------
    // Exponent deltas used by F_PREP, F_ALIGN and F_DENORM.
    wire        cv_big_c = !ua.zero && $signed(ua.exp) > 14'sd63;
    wire [13:0] cv_sh    = 14'(14'sd63 - $signed(ua.exp));
    wire signed [12:0] cm_te = $signed({2'b0, a_q[62:52]}) - 13'sd1023;
    wire signed [12:0] cm_sh = cm_te - 13'sd52;
    wire signed [13:0] dn_emin = fmt_q == FMT_D ? -14'sd1022
                               : fmt_q == FMT_S ? -14'sd126 : -14'sd14;
    wire [13:0] dn_sh = 14'(dn_emin - r_exp);

    logic         al_pbig;
    logic [13:0]  al_n;
    wire [109:0]  al_pf = {1'b0, prod, 3'b0};
    wire [109:0]  al_cf = {1'b0, cm, 53'b0, 3'b0};

    logic [127:0] shr_in, shr_out;
    logic [6:0]   shr_amt;
    logic         shr_sat, shr_st;
    always_comb begin
        logic [127:0] x;
        logic         st;
        shr_in  = {ua.mant, 75'b0};
        shr_sat = cv_sh >= 14'd128;
        shr_amt = cv_sh[6:0];
        if (state == F_ALIGN) begin
            shr_in  = {18'b0, al_pbig ? al_cf : al_pf};
            shr_sat = al_n >= 14'd110;
            shr_amt = al_n[6:0];
        end else if (state == F_DENORM) begin
            shr_in  = {64'b0, r_mant};
            shr_sat = dn_sh >= 14'd64;
            shr_amt = dn_sh[6:0];
        end else if (op_q == FP_CVTMOD) begin
            shr_in  = {75'b0, 1'b1, a_q[51:0]};
            shr_sat = 1'b0;
            shr_amt = 7'(-cm_sh);
        end
        x  = shr_in;
        st = 1'b0;
        if (shr_sat) begin
            st = |x;
            x  = '0;
        end else begin
            if (shr_amt[6]) begin st = st | (|x[63:0]); x = {64'b0, x[127:64]}; end
            if (shr_amt[5]) begin st = st | (|x[31:0]); x = {32'b0, x[127:32]}; end
            if (shr_amt[4]) begin st = st | (|x[15:0]); x = {16'b0, x[127:16]}; end
            if (shr_amt[3]) begin st = st | (|x[7:0]);  x = {8'b0,  x[127:8]};  end
            if (shr_amt[2]) begin st = st | (|x[3:0]);  x = {4'b0,  x[127:4]};  end
            if (shr_amt[1]) begin st = st | (|x[1:0]);  x = {2'b0,  x[127:2]};  end
            if (shr_amt[0]) begin st = st | x[0];       x = {1'b0,  x[127:1]};  end
        end
        shr_out = x;
        shr_st  = st;
    end

    wire [109:0] lzc_in  = state == F_NORM ? {r_mant, 46'b0} : sum_r;
    wire [6:0]   norm_lz = lzc110(lzc_in);
    wire [109:0] shl_in  = state == F_ADDNORM ? sum_r
                         : state == F_NORM    ? {46'b0, r_mant}
                         :                      {57'b0, 1'b1, a_q[51:0]};
    wire [6:0]   shl_amt = state == F_PREP ? 7'(cm_sh) : norm_lz;
    wire [109:0] shl_out = shl_in << shl_amt;

    // Float to integer: the value as a fixed-point number with 64 fraction
    // bits (bit 64 is the units), in PREP; rounded, then range-checked, in CVT.
    wire [127:0] cv_y = (!ua.zero && !cv_big_c) ? (shr_out | {127'b0, shr_st}) : 128'b0;
    logic [63:0]  ci_res;
    logic [4:0]   ci_fl;
    logic [64:0]  mag;              // |value|, rounded to an integer (FROUND's too)
    logic         inexact;
    always_comb begin
        logic         ok, big;
        logic [63:0]  sat_pos, sat_neg, val;
        big     = cv_big;
        inexact = cv_g || cv_st;
        mag     = {1'b0, cv_int} + {64'b0, round_up(rm_q, ua.sign, cv_int[0], cv_g, cv_st)};
        case (ity_q)
            2'd0: ok = ua.sign ? mag <= 65'h8000_0000 : mag <= 65'h7FFF_FFFF;
            2'd1: ok = ua.sign ? mag == '0 : mag <= 65'hFFFF_FFFF;
            2'd2: ok = ua.sign ? mag <= 65'h8000_0000_0000_0000 : mag <= 65'h7FFF_FFFF_FFFF_FFFF;
            default: ok = ua.sign ? mag == '0 : !mag[64];
        endcase
        ok = ok && !big && !ua.inf && !ua.nan;
        case (ity_q)
            2'd0:    begin sat_pos = 64'h0000_0000_7FFF_FFFF; sat_neg = 64'hFFFF_FFFF_8000_0000; end
            2'd1:    begin sat_pos = '1;                      sat_neg = '0; end
            2'd2:    begin sat_pos = 64'h7FFF_FFFF_FFFF_FFFF; sat_neg = 64'h8000_0000_0000_0000; end
            default: begin sat_pos = '1;                      sat_neg = '0; end
        endcase
        val = ua.sign ? -mag[63:0] : mag[63:0];
        if (!ok) begin
            ci_res = ua.nan || !ua.sign ? sat_pos : sat_neg;
            ci_fl  = NV;
        end else begin
            // W and WU are sign-extended from 32 bits, as on RV64 they are.
            ci_res = ity_q[1] ? val : {{32{val[31]}}, val[31:0]};
            ci_fl  = inexact ? NX : 5'b0;
        end
    end

    // Integer to float: the integer's magnitude, normalized.
    logic [63:0] ic_mag;
    logic        ic_sign;
    always_comb begin
        logic [63:0] v;
        case (ity_q)
            2'd0:    v = {{32{a_q[31]}}, a_q[31:0]};
            2'd1:    v = {32'b0, a_q[31:0]};
            default: v = a_q;
        endcase
        ic_sign = !ity_q[0] && v[63];
        ic_mag  = ic_sign ? -v : v;
    end

    // FROUND and FROUNDNX: a value at or above 2^(p-1) is already an integer.
    wire rnd_int = $signed(ua.exp) >= (fmt_q == FMT_D ? 14'sd52 : 14'sd23);

    // FCVTMOD.W.D: truncate to an integer, modulo 2^32 (as Spike does it).
    logic [63:0] cm_res;
    logic [4:0]  cm_fl;
    always_comb begin
        logic [10:0] e;
        logic [63:0] fr;
        logic        nx, nv;
        e  = a_q[62:52];
        fr = '0;
        nx = 1'b0;
        nv = 1'b0;
        if (e == '0) begin
            nx = a_q[51:0] != '0;
        end else if (e == '1) begin
            nv = 1'b1;
        end else begin
            if (cm_sh >= 13'sd64)
                fr = '0;
            else if (cm_sh >= 0)
                fr = shl_out[63:0];
            else if (cm_sh > -13'sd64) begin
                fr = shr_out[63:0];
                nx = shr_st;
            end else begin
                fr = '0;
                nx = 1'b1;
            end
            if (cm_te > 13'sd31 || fr > (a_q[63] ? 64'h8000_0000 : 64'h7FFF_FFFF)) begin
                nv = 1'b1;
                nx = 1'b0;
            end
            if (a_q[63]) fr = -fr;
        end
        cm_res = {{32{fr[31]}}, fr[31:0]};
        cm_fl  = (nv ? NV : 5'b0) | (nx ? NX : 5'b0);
    end

    // FLI: the constant, as single precision, widened for D.
    function automatic logic [63:0] fli(logic [1:0] f, logic [4:0] i);
        logic [31:0] t;
        case (i)
            5'd0:  t = 32'hbf800000;  5'd1:  t = 32'h00800000;
            5'd2:  t = 32'h37800000;  5'd3:  t = 32'h38000000;
            5'd4:  t = 32'h3b800000;  5'd5:  t = 32'h3c000000;
            5'd6:  t = 32'h3d800000;  5'd7:  t = 32'h3e000000;
            5'd8:  t = 32'h3e800000;  5'd9:  t = 32'h3ea00000;
            5'd10: t = 32'h3ec00000;  5'd11: t = 32'h3ee00000;
            5'd12: t = 32'h3f000000;  5'd13: t = 32'h3f200000;
            5'd14: t = 32'h3f400000;  5'd15: t = 32'h3f600000;
            5'd16: t = 32'h3f800000;  5'd17: t = 32'h3fa00000;
            5'd18: t = 32'h3fc00000;  5'd19: t = 32'h3fe00000;
            5'd20: t = 32'h40000000;  5'd21: t = 32'h40200000;
            5'd22: t = 32'h40400000;  5'd23: t = 32'h40800000;
            5'd24: t = 32'h41000000;  5'd25: t = 32'h41800000;
            5'd26: t = 32'h43000000;  5'd27: t = 32'h43800000;
            5'd28: t = 32'h47000000;  5'd29: t = 32'h47800000;
            5'd30: t = 32'h7f800000;  default: t = 32'h7fc00000;
        endcase
        if (f == FMT_S) return box(FMT_S, {32'b0, t});
        // Double: the same values, but entry 1 is double's own minimum
        // normal, and infinity and the NaN keep their all-ones exponent.
        if (i == 5'd1)  return 64'h0010_0000_0000_0000;
        if (i == 5'd30) return 64'h7FF0_0000_0000_0000;
        if (i == 5'd31) return 64'h7FF8_0000_0000_0000;
        return {t[31], 11'({3'b0, t[30:23]} + 11'd896), t[22:0], 29'b0};
    endfunction

    // FCLASS.
    wire [9:0] fclass = {ua.nan && !ua.snan, ua.snan,
                         !ua.sign && ua.inf, !ua.sign && !ua.inf && !ua.nan && !ua.zero && !ua.sub,
                         !ua.sign && ua.sub, !ua.sign && ua.zero,
                         ua.sign && ua.zero, ua.sign && ua.sub,
                         ua.sign && !ua.inf && !ua.nan && !ua.zero && !ua.sub, ua.sign && ua.inf};

    // ------------------------------------------------------------------
    // ADD: align the addend to the product and add, in a 110-bit frame:
    // bit 109 for a carry, the larger operand's top at 108, three bits
    // below its last for the smaller one's shifted bits, and a sticky bit
    // for any further down.
    // ------------------------------------------------------------------
    // A step a cycle: ALIGN, ADD (the sum's magnitude), ADDNORM.
    logic [109:0] align_larger, align_lesser;
    logic signed [13:0] align_exp;
    logic         align_sign;
    // The exponents' difference is known before the product is, so MUL
    // works out which operand is the larger and by how much (al_pbig,
    // al_n), and ALIGN only shifts through the shared sticky right shifter.
    always_comb begin
        if (cnone) begin
            align_larger = al_pf; align_lesser = '0; align_exp = pexp; align_sign = psign;
        end else if (al_pbig) begin
            align_larger = al_pf; align_lesser = shr_out[109:0] | {109'b0, shr_st}; align_exp = pexp; align_sign = psign;
        end else begin
            align_larger = al_cf; align_lesser = shr_out[109:0] | {109'b0, shr_st}; align_exp = cexp; align_sign = csign;
        end
    end
    // The sum in ADD and its magnitude in ADDNEG, a cycle each: together
    // they are two 110-bit carry chains, too long for one cycle at 50 MHz.
    wire [109:0] add_rr = al_sub ? al_larger - al_lesser : al_larger + al_lesser;

    // One step of divide or square root.
    wire [54:0] div_diff  = div_rem - {2'b0, div_d};
    wire        div_bit   = !div_diff[54];
    wire [63:0] sq_rem_t  = {sq_rem[61:0], sq_x[113:112]};
    wire [63:0] sq_trial  = {5'b0, quo, 2'b01};
    wire        sq_bit    = sq_rem_t >= sq_trial;
    // The root's exponent: half the radicand's, made even.
    wire signed [13:0] sq_even = $signed(ua.exp) - (ua.exp[0] ? 14'sd1 : 14'sd0);
    wire signed [13:0] sq_exp  = sq_even >>> 1;

    always_ff @(posedge clk) begin
        if (rst || kill) begin
            state <= F_IDLE;
        end else begin
            case (state)
                F_IDLE: if (start) begin
                    op_q  <= op;
                    fmt_q <= fmt;
                    sfmt_q <= sfmt;
                    idx_q <= idx;
                    r_fl  <= '0;
                    rm_q  <= rm;
                    f3_q  <= funct3;
                    neg_q <= neg;
                    ity_q <= ity;
                    a_q   <= a;
                    b_q   <= b;
                    c_q   <= c;
                    state <= F_UNPACK;
                end
                F_UNPACK: state <= F_PREP;      // ua, ub and uc load
                F_PREP: begin
                    flags  <= '0;
                    state  <= F_DONE;
                    cv_int <= cv_y[127:64];
                    cv_g   <= cv_y[63];
                    cv_st  <= cv_y[62:0] != '0;
                    cv_big <= cv_big_c;
                    case (op_q)
                        FP_SGNJ: begin
                            logic s;
                            s = f3_q[1] ? ua.sign ^ ub.sign : f3_q[0] ? !ub.sign : ub.sign;
                            result <= with_sign(fmt_q, ra, s);
                        end
                        FP_MINMAX: begin
                            // FMINM and FMAXM (f3 bit 1): any NaN gives the
                            // canonical NaN.
                            flags <= ua.snan || ub.snan ? NV : 5'b0;
                            if ((ua.nan && ub.nan) || (f3_q[1] && any_nan)) result <= canon_nan(fmt_q);
                            else if (ua.nan)      result <= box(fmt_q, rb);
                            else if (ub.nan)      result <= box(fmt_q, ra);
                            else if (f3_q[0])     result <= box(fmt_q, lt_ab_m ? rb : ra);   // FMAX
                            else                  result <= box(fmt_q, lt_ba_m ? rb : ra);   // FMIN
                        end
                        FP_CMP: begin
                            // FEQ, FLEQ and FLTQ (f3 bit 2) are quiet: only a
                            // signaling NaN is invalid. FLT and FLE signal on any NaN.
                            flags <= f3_q[2] || f3_q[1] ? (ua.snan || ub.snan ? NV : 5'b0)
                                                        : (any_nan ? NV : 5'b0);
                            case (f3_q[1:0])
                                2'b10:   result <= {63'b0, !any_nan && eq_ab};
                                2'b01:   result <= {63'b0, !any_nan && lt_ab};
                                default: result <= {63'b0, !any_nan && (lt_ab || eq_ab)};
                            endcase
                        end
                        FP_CLASS:  result <= {54'b0, fclass};
                        FP_MV_XF:  result <= fmt_q == FMT_D ? a_q
                                           : fmt_q == FMT_S ? {{32{a_q[31]}}, a_q[31:0]}
                                                            : {{48{a_q[15]}}, a_q[15:0]};
                        FP_MV_FX:  result <= box(fmt_q, a_q);
                        FP_FLI:    result <= fli(fmt_q, idx_q);
                        FP_CVTMOD: begin
                            result <= cm_res;
                            flags  <= cm_fl;
                        end
                        FP_ROUND: if (ua.nan) begin
                            result <= canon_nan(fmt_q);
                            flags  <= ua.snan ? NV : 5'b0;
                        end else if (ua.inf || ua.zero || rnd_int) begin
                            result <= box(fmt_q, ra);
                        end else begin
                            state <= F_CVT;
                        end
                        FP_F2I: state <= F_CVT;
                        FP_I2F: if (ic_mag == '0) begin
                            result <= zero_of(fmt_q, 1'b0);
                        end else begin
                            r_sign <= ic_sign;
                            r_exp  <= 14'sd63;
                            r_mant <= ic_mag;
                            state  <= F_NORM;
                        end
                        FP_F2F: if (ua.nan) begin
                            result <= canon_nan(fmt_q);
                            flags  <= ua.snan ? NV : 5'b0;
                        end else if (ua.inf) begin
                            result <= inf_of(fmt_q, ua.sign);
                        end else if (ua.zero) begin
                            result <= zero_of(fmt_q, ua.sign);
                        end else begin
                            r_sign <= ua.sign;
                            r_exp  <= ua.exp;
                            r_mant <= {ua.mant, 11'b0};
                            state  <= F_DENORM;
                        end
                        FP_DIV: if (any_nan || (ua.inf && ub.inf) || (ua.zero && ub.zero)) begin
                            result <= canon_nan(fmt_q);
                            flags  <= ua.snan || ub.snan || !any_nan ? NV : 5'b0;
                        end else if (ua.inf || ub.zero) begin
                            result <= inf_of(fmt_q, ua.sign ^ ub.sign);
                            flags  <= ua.inf ? 5'b0 : DZ;
                        end else if (ua.zero || ub.inf) begin
                            result <= zero_of(fmt_q, ua.sign ^ ub.sign);
                        end else begin
                            is_sqrt <= 1'b0;
                            div_rem <= {2'b0, ua.mant};
                            div_d   <= ub.mant;
                            quo     <= '0;
                            it_exp  <= $signed(ua.exp) - $signed(ub.exp);
                            it_sign <= ua.sign ^ ub.sign;
                            it_cnt  <= 6'd57;
                            state   <= F_ITER;
                        end
                        FP_SQRT: if (ua.nan) begin
                            result <= canon_nan(fmt_q);
                            flags  <= ua.snan ? NV : 5'b0;
                        end else if (ua.zero) begin
                            result <= zero_of(fmt_q, ua.sign);
                        end else if (ua.sign) begin
                            result <= canon_nan(fmt_q);
                            flags  <= NV;
                        end else if (ua.inf) begin
                            result <= inf_of(fmt_q, 1'b0);
                        end else begin
                            // An even exponent: the radicand in [1, 4).
                            is_sqrt <= 1'b1;
                            sq_x    <= ua.exp[0] ? {ua.mant, 61'b0} : {1'b0, ua.mant, 60'b0};
                            sq_rem  <= '0;
                            quo     <= '0;
                            it_exp  <= sq_exp;
                            it_sign <= 1'b0;
                            it_cnt  <= 6'd57;
                            state   <= F_ITER;
                        end
                        default: begin  // FP_FMA, FP_ADD, FP_MUL
                            if (fm_nan || fm_pinv) begin
                                result <= canon_nan(fmt_q);
                                flags  <= fm_snan || fm_pinv ? NV : 5'b0;
                            end else if (fm_pinf) begin
                                if (has_z && fz.inf && fm_zsign != fm_psign) begin
                                    result <= canon_nan(fmt_q);
                                    flags  <= NV;
                                end else begin
                                    result <= inf_of(fmt_q, fm_psign);
                                end
                            end else if (has_z && fz.inf) begin
                                result <= inf_of(fmt_q, fm_zsign);
                            end else if (fm_pzero) begin
                                // The addend as it is, or a zero: two zeros
                                // of opposite sign sum to +0, or -0 rounding
                                // down.
                                if (!has_z)
                                    result <= zero_of(fmt_q, fm_psign);
                                else if (!fz.zero)
                                    result <= with_sign(fmt_q, rz, fm_zsign);
                                else
                                    result <= zero_of(fmt_q, fm_psign == fm_zsign ? fm_psign : rm_q == RDN);
                            end else begin
                                ma    <= fx.mant;
                                mb    <= fy.mant;
                                pexp  <= $signed(fx.exp) + $signed(fy.exp) + 14'sd1;
                                psign <= fm_psign;
                                cm    <= fz.mant;
                                cexp  <= fz.exp;
                                csign <= fm_zsign;
                                cnone <= !has_z || fz.zero;
                                state <= F_MUL;
                            end
                        end
                    endcase
                end
                // F2I's and FROUND's rounding and range check.
                F_CVT: begin
                    state <= F_DONE;
                    if (op_q == FP_F2I) begin
                        result <= ci_res;
                        flags  <= ci_fl;
                    end else begin
                        // NX only for FROUNDNX (ity bit 0).
                        flags <= ity_q[0] && inexact ? NX : 5'b0;
                        if (mag == '0) begin
                            result <= zero_of(fmt_q, ua.sign);
                        end else begin
                            r_fl   <= ity_q[0] && inexact ? NX : 5'b0;
                            r_sign <= ua.sign;
                            r_exp  <= 14'sd63;
                            r_mant <= mag[63:0];
                            state  <= F_NORM;
                        end
                    end
                end
                F_NORM: begin
                    r_exp  <= r_exp - $signed({7'b0, norm_lz});
                    r_mant <= shl_out[63:0];
                    state  <= F_DENORM;
                end
                // The product: its twelve pieces, then their sums. Each sum
                // adds only where its terms overlap.
                F_MUL: begin
                    al_pbig <= $signed(pexp) >= $signed(cexp);
                    al_n    <= $signed(pexp) >= $signed(cexp) ? 14'(pexp - cexp) : 14'(cexp - pexp);
                    for (int i = 0; i < 3; i++)
                        for (int j = 0; j < 4; j++)
                            pq[i][j] <= 41'(ma_slice(i) * mb_slice(j));
                    state   <= F_MUL2;
                end
                F_MUL2: begin
                    for (int i = 0; i < 3; i++) begin
                        pt0[i] <= {42'(pq[i][1]) + 42'(pq[i][0][40:17]), pq[i][0][16:0]};
                        pt1[i] <= {27'(pq[i][3]) + 27'(pq[i][2][40:17]), pq[i][2][16:0]};
                    end
                    state <= F_MUL3;
                end
                F_MUL3: begin
                    for (int i = 0; i < 3; i++)
                        pr[i] <= {45'(pt1[i]) + 45'(pt0[i][58:34]), pt0[i][33:0]};
                    state <= F_MUL4;
                end
                F_MUL4: begin
                    pp01  <= {80'(pr[1]) + 80'(pr[0][78:24]), pr[0][23:0]};
                    state <= F_MUL5;
                end
                F_MUL5: begin
                    prod  <= {58'(pp01[103:48]) + 58'(pr[2]), pp01[47:0]};
                    state <= F_ALIGN;
                end
                F_ALIGN: begin
                    al_larger <= align_larger;
                    al_lesser <= align_lesser;
                    al_exp    <= align_exp;
                    al_sign   <= align_sign;
                    al_sub    <= !cnone && psign != csign;
                    state     <= F_ADD;
                end
                F_ADD: begin
                    sum_r  <= add_rr;
                    state  <= F_ADDNEG;
                end
                F_ADDNEG: begin
                    // Negative only when the two were close enough to be exact.
                    if (al_sub && sum_r[109]) begin
                        sum_r  <= -sum_r;
                        r_sign <= !al_sign;
                    end else begin
                        r_sign <= al_sign;
                    end
                    state <= F_ADDNORM;
                end
                F_ADDNORM: if (sum_r == '0) begin
                    // Exact cancellation: +0, or -0 rounding down.
                    result <= zero_of(fmt_q, rm_q == RDN);
                    flags  <= '0;
                    state  <= F_DONE;
                end else begin
                    r_exp  <= al_exp + 14'sd1 - $signed({7'b0, norm_lz});
                    r_mant <= {shl_out[109:47], shl_out[46:0] != '0};
                    state  <= F_DENORM;
                end
                F_ITER: if (it_cnt != '0) begin
                    it_cnt <= it_cnt - 6'd1;
                    if (is_sqrt) begin
                        sq_x   <= sq_x << 2;
                        sq_rem <= sq_bit ? sq_rem_t - sq_trial : sq_rem_t;
                        quo    <= {quo[55:0], sq_bit};
                    end else begin
                        div_rem <= (div_bit ? div_diff : div_rem) << 1;
                        quo     <= {quo[55:0], div_bit};
                    end
                end else begin
                    // 57 bits: a root's leading one at bit 56; a
                    // quotient's at 56 or (under 1) 55.
                    r_sign <= it_sign;
                    if (is_sqrt || quo[56]) begin
                        r_exp  <= it_exp;
                        r_mant <= {quo, 6'b0, is_sqrt ? sq_rem != '0 : div_rem != '0};
                    end else begin
                        r_exp  <= it_exp - 14'sd1;
                        r_mant <= {quo[55:0], 7'b0, div_rem != '0};
                    end
                    state <= F_DENORM;
                end
                F_DENORM: begin
                    {dn_tiny, dn_below, dn_exp, dn_mant} <=
                        denorm_pack(fmt_q, rm_q, r_sign, r_exp, r_mant, shr_out[63:0] | {63'b0, shr_st});
                    state <= F_ROUND;
                end
                F_ROUND: begin
                    {flags, result} <= round_pack(fmt_q, rm_q, r_sign, dn_tiny, dn_below, dn_exp, dn_mant)
                                     | {r_fl, 64'b0};
                    state <= F_DONE;
                end
                default: state <= F_IDLE;   // F_DONE
            endcase
        end
    end

endmodule
