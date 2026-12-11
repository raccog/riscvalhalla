// The vector unit's word path: integer operations on a doubleword of
// elements at once (8 of e8, 4 of e16, 2 of e32, 1 of e64), for the
// element-wise operations that are the bulk of vector code, as the vector
// unit (rtl/vpu.sv) chooses them. The vector unit reads a doubleword of
// each operand a cycle and writes a doubleword of results a cycle; this is
// the arithmetic between, a pipeline of a fixed four stages whatever the
// operation, so that results come out in the order the operands went in.
//
// Adds, subtracts and compares are SWAR: one 64-bit carry chain with the
// carry kept from crossing out of a lane (the lane's top bit is added
// apart), so they cost what one 64-bit add does. Every lane flag (a carry,
// a compare) is worked out at the lane's top bit, then spread to the lane
// or packed one per lane (fl, lane k at bit k).
//
// Multiplies use eight 17-by-17 signed products, one DSP48 each: eight
// lanes of e8, four of e16 (one product each), or two of e32, each the four
// 16-bit partial products of its halves (the high halves extended as the
// operand's signedness says, the low halves as unsigned), summed. e64
// multiplies stay with the multiplier/divider. A widening multiply takes
// half of a source doubleword (`half`) to make a doubleword of
// double-width products. The stages:
//   S1  the add/compare/logic result; the products' operands (DSP A, B)
//   S2  the products (DSP M)
//   S3  each lane's whole product (e32: the partial products summed)
//   S4  its low or high half, or the wide product, plus or minus the addend
//
// `in` (with the operands and the operation) goes in for one cycle; `out`
// is high four cycles later with res and fl. It holds no other state:
// nothing is ever stalled, and a kill needs nothing here.

module vsimd
    import core_pkg::*;
(
    input  logic         clk,
    input  logic         in,
    input  sw_op_t       op,
    input  logic [1:0]   sewb,      // the source's element width, bytes' log2
    input  logic         sa,        // a multiply's vs2 (or vd, for vmadd) is signed
    input  logic         sb,        // ... and its vs1 (or scalar)
    input  logic         half,      // a widening op's source half
    input  logic [63:0]  a,         // vs2's doubleword
    input  logic [63:0]  b,         // vs1's, or the scalar repeated
    input  logic [63:0]  c,         // vd's (an addend)
    input  logic [7:0]   mb,        // v0's bits for the lanes (vmerge)
    output logic         out,
    output logic [63:0]  res,
    output logic [7:0]   fl
);

    // Each lane's top bit.
    function automatic logic [63:0] tops(logic [1:0] bp);
        case (bp)
            2'd0:    return 64'h8080_8080_8080_8080;
            2'd1:    return 64'h8000_8000_8000_8000;
            2'd2:    return 64'h8000_0000_8000_0000;
            default: return 64'h8000_0000_0000_0000;
        endcase
    endfunction
    // The flags at the lanes' top bits, one per lane.
    function automatic logic [7:0] pack(logic [63:0] v, logic [1:0] bp);
        logic [7:0] f;
        f = '0;
        for (int k = 0; k < 8; k++)
            case (bp)
                2'd0:    f[k] = v[8 * k + 7];
                2'd1:    if (k < 4) f[k] = v[16 * k + 15];
                2'd2:    if (k < 2) f[k] = v[32 * k + 31];
                default: if (k < 1) f[k] = v[63];
            endcase
        return f;
    endfunction
    // One flag per lane, spread over the lane.
    function automatic logic [63:0] spread(logic [7:0] f, logic [1:0] bp);
        logic [63:0] v;
        for (int k = 0; k < 8; k++)
            case (bp)
                2'd0:    v[8 * k +: 8] = {8{f[k]}};
                2'd1:    v[8 * k +: 8] = {8{f[k >> 1]}};
                2'd2:    v[8 * k +: 8] = {8{f[k >> 2]}};
                default: v[8 * k +: 8] = {8{f[0]}};
            endcase
        return v;
    endfunction

    // ------------------------------------------------------------------
    // S1: adds, subtracts, compares, logic
    // ------------------------------------------------------------------
    logic [63:0] r1;
    logic [7:0]  f1;
    always_comb begin
        logic [63:0] h, l, s, d, rd_, co, bo, so, dovf, ltu, lts, x, an, sat;
        logic [7:0]  z8, eq, fco, fbo, fso, fdo, fltu, flts, sel;
        h   = tops(sewb);
        l   = ~h;
        s   = ((a & l) + (b & l)) ^ ((a ^ b) & h);          // a + b
        d   = ((a | h) - (b & l)) ^ ((a ^ ~b) & h);         // a - b
        rd_ = ((b | h) - (a & l)) ^ ((b ^ ~a) & h);         // b - a
        co   = (a & b) | ((a | b) & ~s);                    // carry out of a + b (at the tops)
        bo   = (~a & b) | (~(a ^ b) & d);                   // borrow out of a - b
        so   = ~(a ^ b) & (a ^ s);                          // signed overflow of a + b
        dovf = (a ^ b) & (a ^ d);                           // ... of a - b
        ltu  = bo;
        lts  = ((a ^ b) & a) | (~(a ^ b) & d);
        x    = a ^ b;
        an   = spread(pack(a, sewb), sewb);                 // a's lanes negative
        sat  = (an & h) | (~an & l);                        // ... and so the most negative, else the most positive
        for (int k = 0; k < 8; k++) z8[k] = x[8 * k +: 8] == '0;
        for (int k = 0; k < 8; k++)
            case (sewb)
                2'd0:    eq[k] = z8[k];
                2'd1:    eq[k] = k < 4 && &z8[2 * k +: 2];
                2'd2:    eq[k] = k < 2 && &z8[4 * k +: 4];
                default: eq[k] = k < 1 && &z8;
            endcase
        fco  = pack(co, sewb);
        fbo  = pack(bo, sewb);
        fso  = pack(so, sewb);
        fdo  = pack(dovf, sewb);
        fltu = pack(ltu, sewb);
        flts = pack(lts, sewb);
        sel  = '0;
        f1   = '0;
        r1   = s;
        case (op)
            SW_ADD:   r1 = s;
            SW_SUB:   r1 = d;
            SW_RSUB:  r1 = rd_;
            SW_MINU:  begin sel = fltu; r1 = (spread(sel, sewb) & a) | (~spread(sel, sewb) & b); end
            SW_MIN:   begin sel = flts; r1 = (spread(sel, sewb) & a) | (~spread(sel, sewb) & b); end
            SW_MAXU:  begin sel = fltu; r1 = (spread(sel, sewb) & b) | (~spread(sel, sewb) & a); end
            SW_MAX:   begin sel = flts; r1 = (spread(sel, sewb) & b) | (~spread(sel, sewb) & a); end
            SW_AND:   r1 = a & b;
            SW_OR:    r1 = a | b;
            SW_XOR:   r1 = a ^ b;
            SW_MERGE: r1 = (spread(mb, sewb) & b) | (~spread(mb, sewb) & a);
            SW_SEQ:   f1 = eq;
            SW_SNE:   f1 = ~eq;
            SW_SLTU:  f1 = fltu;
            SW_SLT:   f1 = flts;
            SW_SLEU:  f1 = fltu | eq;
            SW_SLE:   f1 = flts | eq;
            SW_SGTU:  f1 = ~(fltu | eq);
            SW_SGT:   f1 = ~(flts | eq);
            SW_SADDU: begin f1 = fco; r1 = s | spread(fco, sewb); end
            // Signed overflow saturates to the end of a's side.
            SW_SADD:  begin f1 = fso; r1 = (s & ~spread(fso, sewb)) | (spread(fso, sewb) & sat); end
            SW_SSUBU: begin f1 = fbo; r1 = d & ~spread(fbo, sewb); end
            SW_SSUB:  begin f1 = fdo; r1 = (d & ~spread(fdo, sewb)) | (spread(fdo, sewb) & sat); end
            // The mask logicals, on 64 mask bits.
            SW_MANDN: r1 = a & ~b;
            SW_MAND:  r1 = a & b;
            SW_MOR:   r1 = a | b;
            SW_MXOR:  r1 = a ^ b;
            SW_MORN:  r1 = a | ~b;
            SW_MNAND: r1 = ~(a & b);
            SW_MNOR:  r1 = ~(a | b);
            SW_MXNOR: r1 = ~(a ^ b);
            default:  r1 = a;           // SW_CNT: the mask bits as they are
        endcase
    end

    // ------------------------------------------------------------------
    // S1: the products' operands
    // ------------------------------------------------------------------
    wire wide   = op inside {SW_WMUL, SW_WMACC};
    // vmadd and vnmsub multiply vd by vs1 and add vs2.
    wire madd   = op inside {SW_MADD, SW_NMSUB};
    wire  sx = sa, sy = sb;
    logic [63:0] mx, my;
    always_comb begin
        logic [63:0] x0, y0;
        x0 = madd ? c : a;
        y0 = b;
        mx = wide ? {32'b0, half ? x0[63:32] : x0[31:0]} : x0;
        my = wide ? {32'b0, half ? y0[63:32] : y0[31:0]} : y0;
    end

    logic signed [16:0] pa [8], pb [8];
    logic signed [33:0] pp [8];
    always_ff @(posedge clk)
        for (int k = 0; k < 8; k++) begin
            pa[k] <= ext_a(k);
            pb[k] <= ext_b(k);
            pp[k] <= pa[k] * pb[k];
        end
    function automatic logic signed [16:0] ext_a(int k);
        return lane_in(mx, sx, k, 1'b0);
    endfunction
    function automatic logic signed [16:0] ext_b(int k);
        return lane_in(my, sy, k, 1'b1);
    endfunction
    // Multiplier k's operand from v: an e8 lane, an e16 lane, or (e32) a
    // half of lane k / 4 -- the high one for k % 4 of 0 and 1 (x) or 0 and
    // 2 (y), as the partial products HH, HL, LH, LL need.
    function automatic logic signed [16:0] lane_in(logic [63:0] v, logic sgn, int k, logic is_y);
        logic [15:0] p;
        logic        hi;
        case (sewb)
            2'd0:    return {{9{sgn & v[8 * k + 7]}}, v[8 * k +: 8]};
            2'd1:    return k < 4 ? {sgn & v[16 * k + 15], v[16 * k +: 16]} : 17'sd0;
            default: begin
                hi = is_y ? k % 2 == 0 : k % 4 < 2;
                p  = hi ? v[32 * (k / 4) + 16 +: 16] : v[32 * (k / 4) +: 16];
                return {hi & sgn & p[15], p};
            end
        endcase
    endfunction

    // ------------------------------------------------------------------
    // The stages, with what each needs carried along
    // ------------------------------------------------------------------
    logic        v1, v2, v3, v4;
    sw_op_t      o1, o2, o3;
    logic [1:0]  e1, e2, e3;
    logic [63:0] q1, q2, q3;        // the S1 result, carried
    logic [7:0]  g1, g2, g3, g4;    // its flags
    logic [63:0] c1, c2, c3;        // the addend
    logic [127:0] fp3;              // S3: each lane's whole product
    logic [63:0] r4;
    always_ff @(posedge clk) begin
        v1 <= in;
        v2 <= v1;
        v3 <= v2;
        v4 <= v3;
        o1 <= op;    o2 <= o1;    o3 <= o2;
        e1 <= sewb;  e2 <= e1;    e3 <= e2;
        q1 <= r1;    q2 <= q1;    q3 <= q2;
        g1 <= f1;    g2 <= g1;    g3 <= g2;    g4 <= g3;
        c1 <= madd ? a : c;     c2 <= c1;   c3 <= c2;
    end

    // S3: whole products.
    always_ff @(posedge clk) begin
        for (int k = 0; k < 8; k++)
            case (e2)
                2'd0:    fp3[16 * k +: 16] <= pp[k][15:0];
                2'd1:    if (k < 4) fp3[32 * k +: 32] <= pp[k][31:0];
                default: if (k < 2) fp3[64 * k +: 64] <= ({{30{pp[4 * k][33]}}, pp[4 * k]} << 32)
                                                        + ({{30{pp[4 * k + 1][33]}}, pp[4 * k + 1]} << 16)
                                                        + ({{30{pp[4 * k + 2][33]}}, pp[4 * k + 2]} << 16)
                                                        + {{30{pp[4 * k + 3][33]}}, pp[4 * k + 3]};
            endcase
    end

    // S4: the half wanted, and the addend.
    always_comb begin
        logic [63:0] p, h, l, sum, dif;
        logic [1:0]  rb;            // the result's lane width
        p = '0;
        rb = e3;
        case (o3)
            SW_MULH:
                for (int k = 0; k < 8; k++)
                    case (e3)
                        2'd0:    p[8 * k +: 8] = fp3[16 * k + 8 +: 8];
                        2'd1:    if (k < 4) p[16 * k +: 16] = fp3[32 * k + 16 +: 16];
                        default: if (k < 2) p[32 * k +: 32] = fp3[64 * k + 32 +: 32];
                    endcase
            SW_WMUL, SW_WMACC: begin
                p  = fp3[63:0];
                rb = e3 + 2'd1;
            end
            default:
                for (int k = 0; k < 8; k++)
                    case (e3)
                        2'd0:    p[8 * k +: 8] = fp3[16 * k +: 8];
                        2'd1:    if (k < 4) p[16 * k +: 16] = fp3[32 * k +: 16];
                        default: if (k < 2) p[32 * k +: 32] = fp3[64 * k +: 32];
                    endcase
        endcase
        h   = tops(rb);
        l   = ~h;
        sum = ((c3 & l) + (p & l)) ^ ((c3 ^ p) & h);
        dif = ((c3 | h) - (p & l)) ^ ((c3 ^ ~p) & h);
        case (o3)
            SW_MUL, SW_MULH, SW_WMUL:         r4 = p;
            SW_MACC, SW_MADD, SW_WMACC:       r4 = sum;
            SW_NMSAC, SW_NMSUB:               r4 = dif;
            default:                          r4 = q3;
        endcase
    end
    logic [63:0] res_q;
    always_ff @(posedge clk) res_q <= r4;
    assign out = v4;
    assign res = res_q;
    assign fl  = g4;

endmodule
