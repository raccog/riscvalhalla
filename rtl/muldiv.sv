// The M extension: a shift-add multiplier and a restoring divider sharing
// one 64-step loop, one bit per cycle. Every operation takes the same 64
// cycles whatever its operands, so multiplication is constant-time, as
// Zkt asks of MUL, MULH, MULHSU, MULHU and MULW (and division is too,
// though Zkt does not ask it).
//
// `start` (for one cycle, while idle) latches the operands; `done` is high
// for one cycle when `result` is ready, 65 cycles later. `kill` abandons
// the operation in flight (the pipeline flushed the instruction that
// started it), leaving the unit idle at once. Both work on
// magnitudes: signed operands are made positive first and the sign put
// back on the result.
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
    wire [63:0] a_mag = a_neg ? -ax : ax;
    wire [63:0] b_mag = b_neg ? -bx : bx;

    logic         busy;
    logic [6:0]   count;
    md_op_t       op_q;
    logic         word_q, div_q, neg_q, rem_neg_q, by_zero_q;
    logic [63:0]  a_q;          // the extended dividend, for division by zero
    logic [63:0]  d_q;          // multiplicand or divisor magnitude
    // Multiply: {hi, lo} is the product register, lo holding the multiplier
    // as it shifts out. Divide: hi is the partial remainder and lo the
    // dividend shifting into it, quotient bits shifting in behind.
    logic [63:0]  hi, lo;

    wire [64:0] sum  = {1'b0, hi} + {1'b0, d_q};          // multiply step
    wire [64:0] rem2 = {hi, lo[63]};                       // divide step: shift in a bit
    wire [64:0] diff = rem2 - {1'b0, d_q};

    always_ff @(posedge clk) begin
        done <= 1'b0;
        if (rst || kill) begin
            busy <= 1'b0;
        end else if (start && !busy) begin
            busy      <= 1'b1;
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
            lo        <= is_div ? a_mag : b_mag;
            d_q       <= is_div ? b_mag : a_mag;
        end else if (busy) begin
            if (count == 7'd64) begin
                busy <= 1'b0;
                done <= 1'b1;
            end else begin
                count <= count + 7'd1;
                if (!div_q) begin
                    // Add the multiplicand in if the multiplier's low bit
                    // is set, then shift the whole register right.
                    {hi, lo} <= lo[0] ? {sum, lo[63:1]} : {1'b0, hi, lo[63:1]};
                end else if (!diff[64]) begin
                    hi <= diff[63:0];
                    lo <= {lo[62:0], 1'b1};
                end else begin
                    hi <= rem2[63:0];
                    lo <= {lo[62:0], 1'b0};
                end
            end
        end
    end

    // The answer, once the loop is done.
    wire [127:0] prod     = neg_q ? -{hi, lo} : {hi, lo};
    wire [63:0]  quot     = by_zero_q ? '1 : neg_q ? -lo : lo;
    wire [63:0]  rem      = by_zero_q ? a_q : rem_neg_q ? -hi : hi;
    logic [63:0] full;
    always_comb
        case (op_q)
            MD_MUL:                     full = prod[63:0];
            MD_MULH, MD_MULHSU, MD_MULHU: full = prod[127:64];
            MD_DIV, MD_DIVU:            full = quot;
            default:                    full = rem;
        endcase
    assign result = word_q ? {{32{full[31]}}, full[31:0]} : full;

endmodule
