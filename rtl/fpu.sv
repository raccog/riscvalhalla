// The floating-point unit for F and D: IEEE 754 binary32 and binary64, with
// RISC-V's choices (canonical NaNs, no payload propagation, tininess
// detected after rounding, NaN-boxed single precision in the 64-bit f
// registers). Spike's softfloat is the reference it runs in lockstep with,
// so where IEEE leaves a choice this makes softfloat's.
//
// One operation at a time: `start` (one cycle) latches the operation and
// its operands, and `done` rises for one cycle when `result` and `flags`
// (fflags' NV DZ OF UF NX) are ready. They hold until the next start.
//
//   PREP   unpack the operands; finish everything that needs no rounding
//          (sign injection, min/max, compares, classify, moves, float to
//          integer) and every special case (NaN, infinity, zero)
//   MUL    the significands' product, exactly (53 x 53 bits)
//   ADD    the addend aligned to it and added, exactly but for a sticky
//          bit, and normalized
//   ITER   divide or square root, a quotient or root bit per cycle (57)
//   ROUND  round and pack: the one rounding path every result shares
//   DONE
//
// So an add, multiply or FMA takes 5 cycles from start to done, a
// conversion that rounds 3, the rest 2, and divide and square root 60.
//
// Single precision goes through the same datapath as double: its
// significand is the top 24 bits of the 53, and it is rounded once, at the
// end, to 24 bits and its own exponent range. Everything before ROUND is
// exact (a sticky bit stands for whatever was shifted away), so that
// rounding is the only one.

module fpu
    import core_pkg::*;
(
    input  logic        clk,
    input  logic        rst,
    input  logic        start,
    input  fpu_op_t     op,
    input  logic        dbl,        // D, else S (for F2F: the destination)
    input  logic [2:0]  rm,         // already resolved: 0 RNE .. 4 RMM
    input  logic [2:0]  funct3,     // SGNJ's, MINMAX's and CMP's selector
    input  logic [1:0]  neg,        // {negate the product, negate the addend}
    input  logic [1:0]  ity,        // conversions' integer: W, WU, L, LU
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
    // A single-precision value must be NaN-boxed (bits 63:32 all ones);
    // anything else reads as the canonical NaN. Returns the value's own
    // bits, right-aligned.
    function automatic logic [63:0] unbox(logic d, logic [63:0] v);
        if (d) return v;
        return v[63:32] == '1 ? {32'b0, v[31:0]} : 64'h7FC0_0000;
    endfunction

    function automatic logic [63:0] box(logic d, logic [63:0] v);
        return d ? v : {32'hFFFF_FFFF, v[31:0]};
    endfunction

    function automatic logic [63:0] canon_nan(logic d);
        return d ? 64'h7FF8_0000_0000_0000 : 64'hFFFF_FFFF_7FC0_0000;
    endfunction
    function automatic logic [63:0] inf_of(logic d, logic s);
        return d ? {s, 11'h7FF, 52'b0} : {32'hFFFF_FFFF, s, 8'hFF, 23'b0};
    endfunction
    function automatic logic [63:0] zero_of(logic d, logic s);
        return d ? {s, 63'b0} : {32'hFFFF_FFFF, s, 31'b0};
    endfunction

    // Leading zeros (the width when all zero).
    function automatic logic [6:0] lzc64(logic [63:0] v);
        logic [6:0] n = 7'd64;
        for (int i = 0; i < 64; i++) if (v[i]) n = 7'(63 - i);
        return n;
    endfunction
    function automatic logic [6:0] lzc110(logic [109:0] v);
        logic [6:0] n = 7'd110;
        for (int i = 0; i < 110; i++) if (v[i]) n = 7'(109 - i);
        return n;
    endfunction

    // Shift right, ORing whatever falls off into bit 0 (a sticky bit).
    function automatic logic [109:0] shr_jam110(logic [109:0] v, logic [13:0] n);
        if (n >= 14'd110) return {109'b0, |v};
        return (v >> n) | {109'b0, |(v & ((110'd1 << n) - 110'd1))};
    endfunction
    function automatic logic [63:0] shr_jam64(logic [63:0] v, logic [13:0] n);
        if (n >= 14'd64) return {63'b0, |v};
        return (v >> n) | {63'b0, |(v & ((64'd1 << n) - 64'd1))};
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

    function automatic fval_t unpack(logic d, logic [63:0] raw);
        fval_t       u;
        logic [63:0] r;
        logic [10:0] e;
        logic [51:0] f;
        logic        e_max, e_zero;
        logic [6:0]  lz;
        logic signed [13:0] bias;
        r    = unbox(d, raw);
        u    = '0;
        bias = d ? 14'sd1023 : 14'sd127;
        if (d) begin
            u.sign = r[63];
            e      = r[62:52];
            f      = r[51:0];
            e_max  = r[62:52] == '1;
            e_zero = r[62:52] == '0;
        end else begin
            u.sign = r[31];
            e      = {3'b0, r[30:23]};
            f      = {r[22:0], 29'b0};
            e_max  = r[30:23] == '1;
            e_zero = r[30:23] == '0;
        end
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

    // Rounds sign * mant * 2^(exp - 63) (mant's leading one at bit 63, any
    // lower bits ORed into bit 0) to the format, and packs it. Returns
    // {flags, value}.
    function automatic logic [68:0] round_pack(logic d, logic [2:0] r, logic s,
                                               logic signed [13:0] exp, logic [63:0] mant);
        logic signed [13:0] emin, emax, bias, e;
        logic [63:0] m;
        logic [53:0] kept, sum;
        logic        g, st, inc, carry, normal, inexact, tiny, ovf, maxmag;
        logic        lsb_n, g_n, st_n, all_ones_n;
        logic [10:0] biased;
        logic [63:0] bits;
        logic [4:0]  fl;
        emin = d ? -14'sd1022 : -14'sd126;
        emax = d ? 14'sd1023 : 14'sd127;
        bias = d ? 14'sd1023 : 14'sd127;
        // Below the normal range: shift down to emin's scale.
        if (exp < emin) begin
            m = shr_jam64(mant, 14'(emin - exp));
            e = emin;
        end else begin
            m = mant;
            e = exp;
        end
        if (d) begin
            kept   = {1'b0, m[63:11]};
            g      = m[10];
            st     = m[9:0] != '0;
            lsb_n  = mant[11];
            g_n    = mant[10];
            st_n   = mant[9:0] != '0;
            all_ones_n = mant[63:11] == '1;
        end else begin
            kept   = {30'b0, m[63:40]};
            g      = m[39];
            st     = m[38:0] != '0;
            lsb_n  = mant[40];
            g_n    = mant[39];
            st_n   = mant[38:0] != '0;
            all_ones_n = mant[63:40] == '1;
        end
        inexact = g || st;
        inc     = round_up(r, s, kept[0], g, st);
        sum     = kept + {53'b0, inc};
        carry   = d ? sum[53] : sum[24];
        if (carry) begin
            sum = sum >> 1;
            e   = e + 14'sd1;
        end
        normal = d ? sum[52] : sum[23];
        biased = normal ? 11'(e + bias) : 11'd0;
        ovf    = e > emax;
        // Tiny after rounding: below 2^emin even when rounded to the full
        // precision with an unbounded exponent (softfloat's
        // softfloat_tininess_afterRounding, RISC-V's choice).
        tiny = exp < emin - 14'sd1
            || (exp == emin - 14'sd1 && !(all_ones_n && round_up(r, s, lsb_n, g_n, st_n)));
        fl = '0;
        if (ovf) begin
            fl     = OF | NX;
            maxmag = r == RTZ || (r == RDN && !s) || (r == RUP && s);
            bits   = d ? (maxmag ? {s, 11'h7FE, {52{1'b1}}} : {s, 11'h7FF, 52'b0})
                       : (maxmag ? {32'hFFFF_FFFF, s, 8'hFE, {23{1'b1}}} : {32'hFFFF_FFFF, s, 8'hFF, 23'b0});
        end else begin
            if (inexact) fl = fl | NX;
            if (exp < emin && tiny && inexact) fl = fl | UF;
            bits = d ? {s, biased, sum[51:0]} : {32'hFFFF_FFFF, s, biased[7:0], sum[22:0]};
        end
        return {fl, bits};
    endfunction

    // ------------------------------------------------------------------
    // State
    // ------------------------------------------------------------------
    typedef enum logic [2:0] { F_IDLE, F_PREP, F_MUL, F_ADD, F_ITER, F_ROUND, F_DONE } fstate_t;
    fstate_t state;

    fpu_op_t     op_q;
    logic        dbl_q;
    logic [2:0]  rm_q;
    /* verilator lint_off UNUSEDSIGNAL */
    logic [2:0]  f3_q;          // bit 2 is never set (the selectors are 0 to 2)
    /* verilator lint_on UNUSEDSIGNAL */
    logic [1:0]  neg_q, ity_q;
    logic [63:0] a_q, b_q, c_q;

    // FMA: the product's operands, then the product; the addend.
    logic [52:0]  ma, mb;
    logic [105:0] prod;
    logic signed [13:0] pexp;       // the exponent of the product's bit 105
    logic         psign;
    logic [52:0]  cm;
    logic signed [13:0] cexp;
    logic         csign, cnone;     // no addend (a multiply, or a zero addend)

    // What ROUND rounds.
    logic         r_sign;
    logic signed [13:0] r_exp;
    logic [63:0]  r_mant;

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
    // PREP: unpack, and everything that finishes here
    // ------------------------------------------------------------------
    fval_t ua, ub, uc;
    logic [63:0] ra, rb;
    // Only FCLASS asks whether a value is subnormal, and only of rs1.
    /* verilator lint_off UNUSEDSIGNAL */
    fval_t src;
    assign ua  = unpack(dbl_q, a_q);
    assign ub  = unpack(dbl_q, b_q);
    assign uc  = unpack(dbl_q, c_q);
    assign src = unpack(!dbl_q, a_q);   // F2F's source, in the other format
    assign ra  = unbox(dbl_q, a_q);
    assign rb  = unbox(dbl_q, b_q);
    wire [63:0] rz = op_q == FP_ADD ? rb : unbox(dbl_q, c_q);     // FMA's addend's bits
    /* verilator lint_on UNUSEDSIGNAL */

    // Ordering, on the values' own bits: magnitudes compare as integers.
    wire [62:0] mag_a   = dbl_q ? ra[62:0] : {32'b0, ra[30:0]};
    wire [62:0] mag_b   = dbl_q ? rb[62:0] : {32'b0, rb[30:0]};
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

    // Float to integer: the value as a fixed-point number with 64 fraction
    // bits (bit 64 is the units), rounded, then range-checked.
    logic [63:0]  ci_res;
    logic [4:0]   ci_fl;
    always_comb begin
        logic [127:0] y;
        logic [64:0]  mag;
        logic         g, st, inexact, ok, big;
        logic [63:0]  sat_pos, sat_neg, val;
        y   = '0;
        big = !ua.zero && $signed(ua.exp) > 14'sd63;
        if (!ua.zero && !big) begin
            logic [13:0] sh;
            sh = 14'(14'sd63 - $signed(ua.exp));
            if (sh >= 14'd128) y = {127'b0, 1'b1};
            else               y = ({ua.mant, 75'b0} >> sh)
                                 | {127'b0, |({ua.mant, 75'b0} & ((128'd1 << sh) - 128'd1))};
        end
        g       = y[63];
        st      = y[62:0] != '0;
        inexact = g || st;
        mag     = {1'b0, y[127:64]} + {64'b0, round_up(rm_q, ua.sign, y[64], g, st)};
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
    wire [6:0] ic_lz = lzc64(ic_mag);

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
    logic [109:0] add_r;
    logic         add_sign, add_zero;
    logic signed [13:0] add_exp;
    always_comb begin
        logic [109:0] pf, cf, larger, lesser, rr;
        logic signed [14:0] diff;
        logic signed [13:0] tf;
        logic bsign, sub;
        pf   = {1'b0, prod, 3'b0};
        cf   = {1'b0, cm, 53'b0, 3'b0};
        diff = $signed({pexp[13], pexp}) - $signed({cexp[13], cexp});
        sub  = !cnone && psign != csign;
        if (cnone) begin
            larger = pf; lesser = '0; tf = pexp; bsign = psign;
        end else if (diff >= 0) begin
            larger = pf; lesser = shr_jam110(cf, 14'(diff)); tf = pexp; bsign = psign;
        end else begin
            larger = cf; lesser = shr_jam110(pf, 14'(-diff)); tf = cexp; bsign = csign;
        end
        rr = sub ? larger - lesser : larger + lesser;
        // Negative only when the two were close enough to be exact.
        if (sub && rr[109]) begin
            rr       = -rr;
            add_sign = !bsign;
        end else begin
            add_sign = bsign;
        end
        add_zero = rr == '0;
        add_r    = rr << lzc110(rr);
        add_exp  = tf + 14'sd1 - $signed({7'b0, lzc110(rr)});
    end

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
        if (rst) begin
            state <= F_IDLE;
        end else begin
            case (state)
                F_IDLE: if (start) begin
                    op_q  <= op;
                    dbl_q <= dbl;
                    rm_q  <= rm;
                    f3_q  <= funct3;
                    neg_q <= neg;
                    ity_q <= ity;
                    a_q   <= a;
                    b_q   <= b;
                    c_q   <= c;
                    state <= F_PREP;
                end
                F_PREP: begin
                    flags <= '0;
                    state <= F_DONE;
                    case (op_q)
                        FP_SGNJ: begin
                            logic s;
                            s = f3_q[1] ? ua.sign ^ ub.sign : f3_q[0] ? !ub.sign : ub.sign;
                            result <= dbl_q ? {s, ra[62:0]} : box(1'b0, {32'b0, s, ra[30:0]});
                        end
                        FP_MINMAX: begin
                            flags <= ua.snan || ub.snan ? NV : 5'b0;
                            if (ua.nan && ub.nan) result <= canon_nan(dbl_q);
                            else if (ua.nan)      result <= box(dbl_q, rb);
                            else if (ub.nan)      result <= box(dbl_q, ra);
                            else if (f3_q[0])     result <= box(dbl_q, lt_ab_m ? rb : ra);   // FMAX
                            else                  result <= box(dbl_q, lt_ba_m ? rb : ra);   // FMIN
                        end
                        FP_CMP: begin
                            // FEQ is quiet: only a signaling NaN is invalid.
                            // FLT and FLE signal on any NaN.
                            case (f3_q[1:0])
                                2'b10:   begin result <= {63'b0, !any_nan && eq_ab};
                                               flags <= ua.snan || ub.snan ? NV : 5'b0; end
                                2'b01:   begin result <= {63'b0, !any_nan && lt_ab};
                                               flags <= any_nan ? NV : 5'b0; end
                                default: begin result <= {63'b0, !any_nan && (lt_ab || eq_ab)};
                                               flags <= any_nan ? NV : 5'b0; end
                            endcase
                        end
                        FP_CLASS:  result <= {54'b0, fclass};
                        FP_MV_XF:  result <= dbl_q ? a_q : {{32{a_q[31]}}, a_q[31:0]};
                        FP_MV_FX:  result <= box(dbl_q, a_q);
                        FP_F2I: begin
                            result <= ci_res;
                            flags  <= ci_fl;
                        end
                        FP_I2F: if (ic_mag == '0) begin
                            result <= zero_of(dbl_q, 1'b0);
                        end else begin
                            r_sign <= ic_sign;
                            r_exp  <= 14'sd63 - $signed({7'b0, ic_lz});
                            r_mant <= ic_mag << ic_lz;
                            state  <= F_ROUND;
                        end
                        FP_F2F: if (src.nan) begin
                            result <= canon_nan(dbl_q);
                            flags  <= src.snan ? NV : 5'b0;
                        end else if (src.inf) begin
                            result <= inf_of(dbl_q, src.sign);
                        end else if (src.zero) begin
                            result <= zero_of(dbl_q, src.sign);
                        end else begin
                            r_sign <= src.sign;
                            r_exp  <= src.exp;
                            r_mant <= {src.mant, 11'b0};
                            state  <= F_ROUND;
                        end
                        FP_DIV: if (any_nan || (ua.inf && ub.inf) || (ua.zero && ub.zero)) begin
                            result <= canon_nan(dbl_q);
                            flags  <= ua.snan || ub.snan || !any_nan ? NV : 5'b0;
                        end else if (ua.inf || ub.zero) begin
                            result <= inf_of(dbl_q, ua.sign ^ ub.sign);
                            flags  <= ua.inf ? 5'b0 : DZ;
                        end else if (ua.zero || ub.inf) begin
                            result <= zero_of(dbl_q, ua.sign ^ ub.sign);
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
                            result <= canon_nan(dbl_q);
                            flags  <= ua.snan ? NV : 5'b0;
                        end else if (ua.zero) begin
                            result <= zero_of(dbl_q, ua.sign);
                        end else if (ua.sign) begin
                            result <= canon_nan(dbl_q);
                            flags  <= NV;
                        end else if (ua.inf) begin
                            result <= inf_of(dbl_q, 1'b0);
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
                                result <= canon_nan(dbl_q);
                                flags  <= fm_snan || fm_pinv ? NV : 5'b0;
                            end else if (fm_pinf) begin
                                if (has_z && fz.inf && fm_zsign != fm_psign) begin
                                    result <= canon_nan(dbl_q);
                                    flags  <= NV;
                                end else begin
                                    result <= inf_of(dbl_q, fm_psign);
                                end
                            end else if (has_z && fz.inf) begin
                                result <= inf_of(dbl_q, fm_zsign);
                            end else if (fm_pzero) begin
                                // The addend as it is, or a zero: two zeros
                                // of opposite sign sum to +0, or -0 rounding
                                // down.
                                if (!has_z)
                                    result <= zero_of(dbl_q, fm_psign);
                                else if (!fz.zero)
                                    result <= dbl_q ? {fm_zsign, rz[62:0]}
                                                    : box(1'b0, {32'b0, fm_zsign, rz[30:0]});
                                else
                                    result <= zero_of(dbl_q, fm_psign == fm_zsign ? fm_psign : rm_q == RDN);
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
                F_MUL: begin
                    prod  <= ma * mb;
                    state <= F_ADD;
                end
                F_ADD: if (add_zero) begin
                    // Exact cancellation: +0, or -0 rounding down.
                    result <= zero_of(dbl_q, rm_q == RDN);
                    flags  <= '0;
                    state  <= F_DONE;
                end else begin
                    r_sign <= add_sign;
                    r_exp  <= add_exp;
                    r_mant <= {add_r[109:47], add_r[46:0] != '0};
                    state  <= F_ROUND;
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
                    state <= F_ROUND;
                end
                F_ROUND: begin
                    {flags, result} <= round_pack(dbl_q, rm_q, r_sign, r_exp, r_mant);
                    state <= F_DONE;
                end
                default: state <= F_IDLE;   // F_DONE
            endcase
        end
    end

endmodule
