// The rest of Zbb and Zbs, and Zicond. Another instruction can use the result a cycle
// later than one of the ALU's, which keeps all this off the path from there back to
// decode.
//
// It is written so that each bit of the result takes few of an FPGA's LUTs.
module bitmanip
  import riscv_pkg::*;
(
    input  bits_op_t    op,
    input  logic        word,
    input  logic [63:0] a,
    input  logic [63:0] b,
    input  logic        less,   // whether a < b, for the smaller and the greater
    output logic [63:0] result
);
  // Zeros at either end are counted as the ones of a mask that covers them. In the lower
  // half alone, the upper one stops the count of trailing zeros, and for leading zeros
  // the halves change places.
  logic [63:0] reversed, from_low, trailing, counted;

  for (genvar i = 0; i < 64; i++) begin : g_reverse
    assign reversed[i] = a[63-i];
  end

  always_comb begin
    from_low = op == BITS_CLZ ? (word ? {32'b0, reversed[63:32]} : reversed) : a;
    if (word) from_low[32] = 1'b1;
    trailing = ~from_low & (from_low - 64'd1);
    counted  = op == BITS_CPOP ? {word ? 32'b0 : a[63:32], a[31:0]} : trailing;
  end

  // The ones of six bits at a time, and then those of each of the counts' bits.
  function automatic logic [2:0] ones(logic [5:0] v);
    return 3'(v[0]) + 3'(v[1]) + 3'(v[2]) + 3'(v[3]) + 3'(v[4]) + 3'(v[5]);
  endfunction

  logic [65:0]      padded;
  logic [2:0][11:0] columns;
  logic [2:0][3:0]  sums;
  logic [6:0]       count;

  assign padded = {2'b0, counted};
  always_comb begin
    columns = '0;
    for (int i = 0; i < 11; i++) {columns[2][i], columns[1][i], columns[0][i]} = ones(padded[6*i+:6]);
    for (int i = 0; i < 3; i++) sums[i] = 4'(ones(columns[i][5:0])) + 4'(ones(columns[i][11:6]));
    count = 7'(sums[0]) + {2'b0, sums[1], 1'b0} + {1'b0, sums[2], 2'b0};
  end

  // What takes a bit of `a`, of `b` and of a mask with a single one.
  typedef enum logic [2:0] {
    PICK_ZERO,
    PICK_A,
    PICK_B,
    PICK_SET,
    PICK_CLR,
    PICK_INV
  } pick_t;

  pick_t       pick;
  logic [63:0] bit_mask, picked, swapped;
  logic [7:0]  high, low, nonzero, fill;
  logic        b_zero;

  assign b_zero = b == '0;
  assign high   = 8'd1 << b[5:3];
  assign low    = 8'd1 << b[2:0];

  always_comb begin
    unique case (op)
      BITS_MIN, BITS_MINU: pick = less ? PICK_A : PICK_B;
      BITS_MAX, BITS_MAXU: pick = less ? PICK_B : PICK_A;
      BITS_SET:            pick = PICK_SET;
      BITS_CLR:            pick = PICK_CLR;
      BITS_INV:            pick = PICK_INV;
      BITS_ZERO_EQZ:       pick = b_zero ? PICK_ZERO : PICK_A;
      BITS_ZERO_NEZ:       pick = b_zero ? PICK_A : PICK_ZERO;
      default:             pick = PICK_A;  // the sign extensions
    endcase

    for (int i = 0; i < 64; i++) begin
      bit_mask[i] = high[i/8] && low[i%8];
      unique case (pick)
        PICK_A:   picked[i] = a[i];
        PICK_B:   picked[i] = b[i];
        PICK_SET: picked[i] = a[i] || bit_mask[i];
        PICK_CLR: picked[i] = a[i] && !bit_mask[i];
        PICK_INV: picked[i] = a[i] ^ bit_mask[i];
        default:  picked[i] = 1'b0;
      endcase
    end
  end

  // Then each byte is that, one of `a` in the other order, or eight times the same bit.
  typedef enum logic [1:0] {
    BYTE_PICKED,
    BYTE_SWAPPED,
    BYTE_FILL
  } byte_t;

  byte_t [7:0] choice;

  always_comb begin
    for (int i = 0; i < 8; i++) begin
      swapped[8*i+:8] = a[56-8*i+:8];
      nonzero[i]      = a[8*i+:8] != 8'b0;
      unique case (op)
        BITS_ORC_B:                                    {choice[i], fill[i]} = {BYTE_FILL, nonzero[i]};
        BITS_REV8:                                     {choice[i], fill[i]} = {BYTE_SWAPPED, 1'b0};
        BITS_SEXT_B: {choice[i], fill[i]} = {i >= 1 ? BYTE_FILL : BYTE_PICKED, a[7]};
        BITS_SEXT_H: {choice[i], fill[i]} = {i >= 2 ? BYTE_FILL : BYTE_PICKED, a[15]};
        BITS_CLZ, BITS_CTZ, BITS_CPOP, BITS_EXT: {choice[i], fill[i]} = {BYTE_FILL, 1'b0};
        default:                                       {choice[i], fill[i]} = {BYTE_PICKED, 1'b0};
      endcase
      unique case (choice[i])
        BYTE_FILL:    result[8*i+:8] = {8{fill[i]}};
        BYTE_SWAPPED: result[8*i+:8] = swapped[8*i+:8];
        default:      result[8*i+:8] = picked[8*i+:8];
      endcase
    end
    if (op inside {BITS_CLZ, BITS_CTZ, BITS_CPOP}) result[6:0] = count;
    if (op == BITS_EXT) result[0] = (a & bit_mask) != '0;
  end
endmodule
