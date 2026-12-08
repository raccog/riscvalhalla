// The M extension: a multiplier built of DSP48 slices, and a restoring
// divider, one quotient bit per cycle.
//
// A multiplication is twelve 24-by-17-bit products of the magnitudes'
// slices (one DSP48 each, as in the FPU), summed over four cycles, one
// adder deep in each: every multiplication takes the same 10 cycles from
// start to done whatever its operands, so it is constant-time, as Zkt asks
// of MUL, MULH, MULHSU, MULHU and MULW. Keep it so.
//
// A division skips the dividend's leading zero bytes (shifting them out in
// a cycle of its own), then runs a step for each bit left: from 5 cycles
// (a zero dividend) to 69. Zkt does not ask division to be constant-time.
//
// `start` (for one cycle, while idle) latches the operands; `done` is high
// for one cycle when `result` is ready. `kill` abandons the operation in
// flight (the pipeline flushed the instruction that started it), leaving
// the unit idle at once. Both work on magnitudes: signed operands are made
// positive first and the sign put back on the result, each in a cycle of
// its own (a 64- or 128-bit negation is a long carry), around the steps
// and a cycle to select.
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

    logic         busy, prep;   // prep: the operands are not yet magnitudes
    logic         skip;         // a division's dividend has its zero bytes to shed
    logic         lo_neg, d_neg;
    logic         lo_zero;      // the low half was zero: its negation carries
    logic [6:0]   count;
    md_op_t       op_q;
    logic         word_q, div_q, neg_q, rem_neg_q, by_zero_q;
    logic [63:0]  a_q;          // the extended dividend, for division by zero
    logic [63:0]  d_q;          // multiplicand or divisor magnitude
    // Multiply: {hi, lo} is the product register, lo holding the multiplier
    // as it shifts out. Divide: hi is the partial remainder and lo the
    // dividend shifting into it, quotient bits shifting in behind.
    logic [63:0]  hi, lo;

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

    // The product: slices of d_q (24 bits, three) by slices of lo (17
    // bits, four); then summed in pairs, a level each cycle (MUL2..MUL5).
    logic [2:0]   mstep;        // which of the multiply's cycles comes next (0: none)
    logic [40:0]  pq [3][4];
    logic [57:0]  pt0 [3];      // slices 0 and 1 of lo, for each slice of d_q
    logic [57:0]  pt1 [3];      // ... and slices 2 and 3
    logic [91:0]  pr [3];       // all of lo, for each slice of d_q
    logic [115:0] pp01;
    wire  [71:0]  dq_pad = {8'b0, d_q};
    wire  [67:0]  lo_pad = {4'b0, lo};

    always_ff @(posedge clk) begin
        done <= 1'b0;
        if (rst || kill) begin
            busy <= 1'b0;
        end else if (start && !busy) begin
            busy      <= 1'b1;
            prep      <= 1'b1;
            skip      <= is_div;
            mstep     <= is_div ? 3'd0 : 3'd1;
            count     <= '0;
            op_q      <= op;
            word_q    <= word;
            div_q     <= is_div;
            a_q       <= ax;
            by_zero_q <= bx == 64'd0;
            // The product's sign, or the quotient's; a remainder takes the
            // dividend's.
            neg_q     <= a_neg ^ b_neg;
            rem_neg_q <= a_neg;
            hi        <= '0;
            lo        <= is_div ? ax : bx;
            d_q       <= is_div ? bx : ax;
            lo_neg    <= is_div ? a_neg : b_neg;
            d_neg     <= is_div ? b_neg : a_neg;
        end else if (busy) begin
            if (prep) begin
                prep <= 1'b0;
                if (lo_neg) lo  <= -lo;
                if (d_neg)  d_q <= -d_q;
            end else if (skip) begin
                skip  <= 1'b0;
                lo    <= lo << {zbytes, 3'b000};
                count <= {zbytes, 3'b000};
            end else if (mstep != 3'd0) begin
                // The multiply's five cycles, then on to the sign (64).
                mstep <= mstep == 3'd5 ? 3'd0 : mstep + 3'd1;
                case (mstep)
                    3'd1:
                        for (int i = 0; i < 3; i++)
                            for (int j = 0; j < 4; j++)
                                pq[i][j] <= 41'(dq_pad[24 * i +: 24] * lo_pad[17 * j +: 17]);
                    3'd2:
                        for (int i = 0; i < 3; i++) begin
                            pt0[i] <= {41'(pq[i][1]) + 41'(pq[i][0][40:17]), pq[i][0][16:0]};
                            pt1[i] <= {41'(pq[i][3]) + 41'(pq[i][2][40:17]), pq[i][2][16:0]};
                        end
                    3'd3:
                        for (int i = 0; i < 3; i++)
                            pr[i] <= {58'(pt1[i]) + 58'(pt0[i][57:34]), pt0[i][33:0]};
                    3'd4:
                        pp01 <= {92'(pr[1]) + 92'(pr[0][91:24]), pr[0][23:0]};
                    default: begin
                        {hi, lo} <= {80'(pp01[115:48]) + pr[2][79:0], pp01[47:0]};
                        count    <= 7'd64;
                    end
                endcase
            end else if (count == 7'd66) begin
                busy   <= 1'b0;
                done   <= 1'b1;
                result <= answer;
            end else if (count == 7'd65) begin
                // The signs go back on, in place: a product's high half
                // takes the low half's borrow.
                count <= 7'd66;
                if (!div_q) begin
                    if (neg_q) hi <= ~hi + {63'b0, lo_zero};
                end else if (rem_neg_q && !by_zero_q) begin
                    hi <= -hi;
                end
            end else if (count == 7'd64) begin
                count   <= 7'd65;
                lo_zero <= lo == '0;
                if (neg_q && !by_zero_q) lo <= -lo;
            end else begin
                count <= count + 7'd1;
                if (!diff[64]) begin
                    hi <= diff[63:0];
                    lo <= {lo[62:0], 1'b1};
                end else begin
                    hi <= rem2[63:0];
                    lo <= {lo[62:0], 1'b0};
                end
            end
        end
    end

    // The answer, once the signs are back on, registered for `result`.
    wire [127:0] prod     = {hi, lo};
    wire [63:0]  quot     = by_zero_q ? '1 : lo;
    wire [63:0]  rem      = by_zero_q ? a_q : hi;
    logic [63:0] full;
    always_comb
        case (op_q)
            MD_MUL:                     full = prod[63:0];
            MD_MULH, MD_MULHSU, MD_MULHU: full = prod[127:64];
            MD_DIV, MD_DIVU:            full = quot;
            default:                    full = rem;
        endcase
    wire [63:0] answer = word_q ? {{32{full[31]}}, full[31:0]} : full;

endmodule
