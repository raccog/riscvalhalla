// The PLIC, laid out as SiFive's and src/plic.rs are: a priority per source from
// 0x0, pending bits at 0x1000, enable bits per context from 0x2000 (0x80 apart),
// and a threshold and claim register per context from 0x200000 (0x1000 apart).
// Priorities have 3 bits. Hart h has context 2h for M mode and 2h+1 for S mode. Offsets
// that name nothing read zero and ignore writes.
//
// Sources are level-triggered. A request stays pending if its line falls, and a
// claimed source makes no other until its handler completes it.
module plic #(
    parameter int SOURCES = 16,  // up to 32; source 0 does not exist
    parameter int HARTS   = 1
) (
    input logic clk,
    input logic rst,
    input logic [SOURCES-1:1] lines,

    // The port of a device; see peripherals.sv. An access must be of one aligned
    // word, since a narrower read of a claim register would lose the interrupt.
    input  logic        req,
    input  logic        we,
    input  logic [21:3] addr,
    input  logic [7:0]  be,
    input  logic [63:0] wdata,
    output logic [63:0] rdata,
    output logic        err,

    output logic [HARTS-1:0] irq_mei,
    output logic [HARTS-1:0] irq_sei
);
  localparam int ID_BITS = $clog2(SOURCES);
  typedef logic [ID_BITS-1:0] id_t;
  localparam int CONTEXTS = 2 * HARTS;
  localparam int CONTEXT_BITS = $clog2(CONTEXTS);

  logic [2:0]         priority_q [SOURCES];
  logic [SOURCES-1:0] enable_q   [CONTEXTS];
  logic [2:0]         threshold_q[CONTEXTS];
  logic [SOURCES-1:0] pending_q, claimed_q;

  // The source each context would claim, or 0.
  id_t best[CONTEXTS], best_q[CONTEXTS];

  // --------------------------------------------------------------- decode

  logic [21:0] offset;
  logic [31:0] value;
  logic        ok, write;
  logic        at_priority, at_pending, at_enable, at_threshold, at_claim;
  logic        claim, complete;
  id_t         source, claim_id;
  logic [CONTEXT_BITS-1:0] context_id;

  assign ok     = be inside {8'h0f, 8'hf0} || (we && be == 8'h00);
  assign offset = {addr, be[4], 2'b00};
  assign value  = be[4] ? wdata[63:32] : wdata[31:0];
  assign write  = req && we && ok && be != 8'h00;
  assign source = offset[2+:ID_BITS];

  assign at_priority  = offset < 22'(4 * SOURCES);
  assign at_pending   = offset == 22'h1000;
  always_comb begin
    at_enable    = 1'b0;
    at_threshold = 1'b0;
    at_claim     = 1'b0;
    for (int c = 0; c < CONTEXTS; c++) begin
      if (offset == 22'h2000 + 22'(c * 'h80)) at_enable = 1'b1;
      if (offset == 22'h200000 + 22'(c * 'h1000)) at_threshold = 1'b1;
      if (offset == 22'h200004 + 22'(c * 'h1000)) at_claim = 1'b1;
    end
  end
  assign context_id = at_enable ? offset[7+:CONTEXT_BITS] : offset[12+:CONTEXT_BITS];

  assign claim_id = best_q[context_id];
  assign claim    = req && !we && ok && at_claim;
  // Completing a source that the context has not enabled does nothing.
  assign complete = write && at_claim && value < 32'(SOURCES)
      && enable_q[context_id][value[ID_BITS-1:0]];

  // ------------------------------------------------------------ registers

  always_ff @(posedge clk) begin
    pending_q <= pending_q | ({lines, 1'b0} & ~claimed_q);
    if (claim) begin
      // Source 0 is never pending, so claiming nothing does nothing.
      pending_q[claim_id] <= 1'b0;
      claimed_q[claim_id] <= claim_id != '0;
    end
    if (complete) claimed_q[value[ID_BITS-1:0]] <= 1'b0;

    if (write && at_priority && source != '0) priority_q[source] <= value[2:0];
    if (write && at_enable) enable_q[context_id] <= {value[SOURCES-1:1], 1'b0};
    if (write && at_threshold) threshold_q[context_id] <= value[2:0];

    if (rst) begin
      pending_q <= '0;
      claimed_q <= '0;
      for (int i = 0; i < SOURCES; i++) priority_q[i] <= '0;
      for (int i = 0; i < CONTEXTS; i++) begin
        enable_q[i]    <= '0;
        threshold_q[i] <= '0;
      end
    end

    err   <= !ok;
    rdata <= '0;
    if (at_priority) rdata <= {2{29'b0, priority_q[source]}};
    if (at_pending) rdata <= {2{32'(pending_q)}};
    if (at_enable) rdata <= {2{32'(enable_q[context_id])}};
    if (at_threshold) rdata <= {2{29'b0, threshold_q[context_id]}};
    if (at_claim) rdata <= {2{32'(claim_id)}};
  end

  // --------------------------------------------------------------- choice

  // The highest priority above the threshold, and of those the lowest source.
  always_comb
    for (int c = 0; c < CONTEXTS; c++) begin
      logic [2:0] level;
      best[c] = '0;
      level   = threshold_q[c];
      for (int i = 1; i < SOURCES; i++)
        if (pending_q[i] && enable_q[c][i] && priority_q[i] > level) begin
          best[c] = id_t'(i);
          level   = priority_q[i];
        end
    end

  // The choice is a cycle behind, and after a claim it would still name the source
  // just claimed. So it is dropped for that cycle, and the handler cannot return
  // into the same interrupt. No other access can come before it is right again.
  always_ff @(posedge clk)
    for (int c = 0; c < CONTEXTS; c++) best_q[c] <= rst || claim ? '0 : best[c];

  always_comb
    for (int h = 0; h < HARTS; h++) begin
      irq_mei[h] = best_q[2*h] != '0;
      irq_sei[h] = best_q[2*h+1] != '0;
    end
endmodule
