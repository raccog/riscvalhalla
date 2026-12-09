// The M extension: a pipelined multiplier built of DSP48 slices, and a
// restoring divider, one quotient bit per cycle.
//
// A multiplication takes four cycles from start to done whatever its
// operands, so it is constant-time, as Zkt asks of MUL, MULH, MULHSU,
// MULHU and MULW. Keep it so: no stage looks at the data to decide
// anything. The operands, as 65-bit two's complement (so that signed and
// unsigned are one case), are cut into slices for twelve 25-by-18-bit
// signed products, one DSP48 each, registered (cycle 0); a carry-save
// tree, with no carry chain in it, sums them to two rows (cycle 1); two
// 64-bit adds, the high half's for either carry from the low, make the
// halves (cycle 2); and the low half's carry picks the high half as the
// answer is chosen (cycle 3, when done is high). Each stage runs every
// cycle on what the one before it holds, with no enable: the operands
// stand still from start to done (EX holds), and a kill only stops the
// count.
//
// A division skips the dividend's leading zero bytes (shifting them out in
// a cycle of its own), then runs a step for each bit left: from 5 cycles
// (a zero dividend) to 69. Zkt does not ask division to be constant-time.
// It works on magnitudes: signed operands are made positive first and the
// sign put back on the result, each in a cycle of its own (a 64- or
// 128-bit negation is a long carry), around the steps and a cycle to
// select.
//
// `start` (for one cycle, while idle) begins an operation on a and b; `done`
// is high for one cycle when `result` is ready. `kill` abandons the
// operation in flight (the pipeline flushed the instruction that started
// it), leaving the unit idle at once.
//
// W forms take the low words, sign- or zero-extended to 64 bits, run the
// 64-bit operation, and sign-extend the low word of the answer. That gives
// the spec's results for the W edge cases too (DIVW of -2^31 by -1 is
// -2^31, a remainder of zero).

module muldiv
    import core_pkg::*;
(
    input  logic        clk,
    input  logic        rst,
    input  logic        start,
    input  logic        kill,
    input  md_op_t      op,
    input  logic        word,
    input  logic [63:0] a,
    input  logic [63:0] b,
    output logic        done,
    output logic [63:0] result
);

    wire is_div = op inside {MD_DIV, MD_DIVU, MD_REM, MD_REMU};
    // Which operands are signed: MULHSU's rs1 is, its rs2 is not.
    wire a_signed = op inside {MD_MUL, MD_MULH, MD_MULHSU, MD_DIV, MD_REM};
    wire b_signed = op inside {MD_MUL, MD_MULH, MD_DIV, MD_REM};

    // The 64-bit operands, after the W forms' extension.
    wire [63:0] ax = !word ? a : a_signed ? {{32{a[31]}}, a[31:0]} : {32'b0, a[31:0]};
    wire [63:0] bx = !word ? b : b_signed ? {{32{b[31]}}, b[31:0]} : {32'b0, b[31:0]};
    wire a_neg = a_signed && ax[63];
    wire b_neg = b_signed && bx[63];

    // ---------------- multiplication ----------------
    // The operands as 65-bit two's complement, and their slices: three of
    // a (24, 24 and a signed 17 bits) and four of b (17, 17, 17 and a
    // signed 14), each a signed DSP48 input (the unsigned ones with a zero
    // on top).
    wire [64:0] am = {a_signed && ax[63], ax};
    wire [64:0] bm = {b_signed && bx[63], bx};
    wire [24:0] sa [3] = '{{1'b0, am[23:0]}, {1'b0, am[47:24]}, {{8{am[64]}}, am[64:48]}};
    wire [17:0] sb [4] = '{{1'b0, bm[16:0]}, {1'b0, bm[33:17]}, {1'b0, bm[50:34]}, {{4{bm[64]}}, bm[64:51]}};

    // Cycle 0: the products, registered in the DSP48s.
    logic [42:0] pq [3][4];
    always_ff @(posedge clk)
        for (int i = 0; i < 3; i++)
            for (int j = 0; j < 4; j++)
                pq[i][j] <= 43'($signed(sa[i]) * $signed(sb[j]));

    // Each product is a row of the sum, at bit 24i + 17j. Products of two
    // unsigned slices are 41 bits and never negative. The rest are signed,
    // w bits wide (34, 38 or 31): such a row is taken with its sign bit
    // inverted, which adds 2^(w-1) to it, and the constant K takes all of
    // those back off.
    function automatic int pw(int i, int j);
        return i < 2 && j < 3 ? 41 : i == 2 && j < 3 ? 34 : i < 2 ? 38 : 31;
    endfunction
    function automatic logic [127:0] kconst();
        logic [127:0] k = '0;
        for (int i = 0; i < 3; i++)
            for (int j = 0; j < 4; j++)
                if (!(i < 2 && j < 3)) k = k - (128'd1 << (24 * i + 17 * j + pw(i, j) - 1));
        return k;
    endfunction
    localparam logic [127:0] K = kconst();

    function automatic logic [127:0] prow(logic [42:0] v, int i, int j);
        logic [127:0] r = '0;
        for (int n = 0; n < 43; n++)
            if (n < pw(i, j) - 1)       r[n] = v[n];
            else if (n == pw(i, j) - 1) r[n] = i < 2 && j < 3 ? v[n] : ~v[n];
        return r << (24 * i + 17 * j);
    endfunction
    logic [127:0] row [13];
    always_comb begin
        for (int i = 0; i < 3; i++)
            for (int j = 0; j < 4; j++)
                row[4 * i + j] = prow(pq[i][j], i, j);
        row[12] = K;
    end

    // Cycle 1: the carry-save tree, 13 rows to 2 in five levels of 3:2
    // compressors, one LUT deep each.
    function automatic logic [255:0] csa(logic [127:0] x, logic [127:0] y, logic [127:0] z);
        return {x ^ y ^ z, ((x & y) | (x & z) | (y & z)) << 1};
    endfunction
    logic [127:0] l1 [9], l2 [6], l3 [4], l4 [3];
    logic [127:0] cs_s, cs_c;
    always_comb begin
        for (int k = 0; k < 4; k++) {l1[2 * k], l1[2 * k + 1]} = csa(row[3 * k], row[3 * k + 1], row[3 * k + 2]);
        l1[8] = row[12];
        for (int k = 0; k < 3; k++) {l2[2 * k], l2[2 * k + 1]} = csa(l1[3 * k], l1[3 * k + 1], l1[3 * k + 2]);
        for (int k = 0; k < 2; k++) {l3[2 * k], l3[2 * k + 1]} = csa(l2[3 * k], l2[3 * k + 1], l2[3 * k + 2]);
        {l4[0], l4[1]} = csa(l3[0], l3[1], l3[2]);
        l4[2] = l3[3];
    end
    always_ff @(posedge clk) {cs_s, cs_c} <= csa(l4[0], l4[1], l4[2]);

    // Cycle 2: the low half, and the high half for a carry in of 0 and of 1.
    logic [64:0] m_lo;          // with its carry out
    logic [63:0] m_hi0, m_hi1;
    /* verilator lint_off UNUSEDSIGNAL */
    wire  [64:0] hi1_sum = {cs_s[127:64], 1'b1} + {cs_c[127:64], 1'b1};
    /* verilator lint_on UNUSEDSIGNAL */
    always_ff @(posedge clk) begin
        m_lo  <= {1'b0, cs_s[63:0]} + {1'b0, cs_c[63:0]};
        m_hi0 <= cs_s[127:64] + cs_c[127:64];
        m_hi1 <= hi1_sum[64:1];
    end

    // Cycle 3: the answer.
    logic        mbusy;
    logic [1:0]  mcount;
    md_op_t      mop_q;
    logic        mword_q;
    wire  [63:0] m_hi = m_lo[64] ? m_hi1 : m_hi0;
    wire  [63:0] m_full = mop_q == MD_MUL ? m_lo[63:0] : m_hi;
    wire  [63:0] m_answer = mword_q ? {{32{m_full[31]}}, m_full[31:0]} : m_full;
    wire         m_done = mbusy && mcount == 2'd3;

    always_ff @(posedge clk) begin
        if (rst || kill) begin
            mbusy <= 1'b0;
        end else if (start && !is_div) begin
            mbusy   <= 1'b1;
            mcount  <= 2'd1;
            mop_q   <= op;
            mword_q <= word;
        end else if (mbusy) begin
            mcount <= mcount + 2'd1;
            if (mcount == 2'd3) mbusy <= 1'b0;
        end
    end

    // ---------------- division ----------------
    logic         busy, prep;   // prep: the operands are not yet magnitudes
    logic         skip;         // the dividend has its zero bytes to shed
    logic         d_neg;
    logic [6:0]   count;
    md_op_t       op_q;
    logic         word_q, neg_q, rem_neg_q, by_zero_q, lo_neg;
    logic [63:0]  a_q;          // the extended dividend, for division by zero
    logic [63:0]  d_answer;     // the result, sign-extended for W (below)
    logic [63:0]  d_q;          // divisor magnitude
    // hi is the partial remainder and lo the dividend shifting into it,
    // quotient bits shifting in behind.
    logic [63:0]  hi, lo;
    logic         d_done;
    logic [63:0]  d_result;

    wire [64:0] rem2 = {hi, lo[63]};                       // divide step: shift in a bit
    wire [64:0] diff = rem2 - {1'b0, d_q};

    // The dividend's leading zero bytes, which change no step but the
    // shift: the steps start that many bits on.
    logic [3:0] zbytes;
    always_comb begin
        zbytes = 4'd8;
        for (int i = 0; i < 8; i++)
            if (lo[8 * i +: 8] != '0) zbytes = 4'(7 - i);
    end

    // Two blocks: the control (busy and the step it is on), which a kill
    // stops, and the data, which a kill need not touch -- whatever it
    // holds is dead once busy drops -- so that the kill (MEM's flush, a
    // late signal) reaches only a few flops, not every bit of the datapath.
    wire d_start = start && is_div && !busy;
    always_ff @(posedge clk) begin
        d_done <= 1'b0;
        if (rst || kill) begin
            busy <= 1'b0;
        end else if (d_start) begin
            busy  <= 1'b1;
            prep  <= 1'b1;
            skip  <= 1'b1;
            count <= '0;
        end else if (busy) begin
            if (prep) begin
                prep <= 1'b0;
            end else if (skip) begin
                skip  <= 1'b0;
                count <= {zbytes, 3'b000};
            end else if (count == 7'd66) begin
                busy   <= 1'b0;
                d_done <= 1'b1;
            end else begin
                count <= count + 7'd1;
            end
        end
    end
    always_ff @(posedge clk) begin
        if (d_start) begin
            op_q      <= op;
            word_q    <= word;
            a_q       <= ax;
            by_zero_q <= bx == 64'd0;
            // The quotient's sign; a remainder takes the dividend's.
            neg_q     <= a_neg ^ b_neg;
            rem_neg_q <= a_neg;
            hi        <= '0;
            lo        <= ax;
            d_q       <= bx;
            lo_neg    <= a_neg;
            d_neg     <= b_neg;
        end else if (busy) begin
            if (prep) begin
                if (lo_neg) lo  <= -lo;
                if (d_neg)  d_q <= -d_q;
            end else if (skip) begin
                lo <= lo << {zbytes, 3'b000};
            end else if (count == 7'd66) begin
                d_result <= d_answer;
            end else if (count == 7'd65) begin
                if (rem_neg_q && !by_zero_q) hi <= -hi;
            end else if (count == 7'd64) begin
                if (neg_q && !by_zero_q) lo <= -lo;
            end else if (!diff[64]) begin
                hi <= diff[63:0];
                lo <= {lo[62:0], 1'b1};
            end else begin
                hi <= rem2[63:0];
                lo <= {lo[62:0], 1'b0};
            end
        end
    end

    // The answer, once the signs are back on, registered for `result`.
    wire [63:0] quot   = by_zero_q ? '1 : lo;
    wire [63:0] rem    = by_zero_q ? a_q : hi;
    wire [63:0] d_full = op_q inside {MD_DIV, MD_DIVU} ? quot : rem;
    assign      d_answer = word_q ? {{32{d_full[31]}}, d_full[31:0]} : d_full;

    assign done   = m_done || d_done;
    assign result = m_done ? m_answer : d_result;

endmodule
