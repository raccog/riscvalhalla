// The PLIC, laid out as SiFive's and src/plic.rs are: a priority per source from
// 0x0, pending bits at 0x1000, enable bits per context from 0x2000 (0x80 apart),
// and a threshold and claim register per context from 0x200000 (0x1000 apart).
// Priorities have 3 bits. Context 0 is M mode and context 1 is S mode. Offsets that
// name nothing read zero and ignore writes.
//
// Sources are level-triggered. A request stays pending if its line falls, and a
// claimed source makes no other until its handler completes it.
module plic #(
    parameter int SOURCES = 16  // up to 32; source 0 does not exist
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

    output logic irq_mei,
    output logic irq_sei
);
  localparam int ID_BITS = $clog2(SOURCES);
  typedef logic [ID_BITS-1:0] id_t;

  logic [2:0]         priority_q [SOURCES];
  logic [SOURCES-1:0] enable_q   [2];
  logic [2:0]         threshold_q[2];
  logic [SOURCES-1:0] pending_q, claimed_q;

  // The source each context would claim, or 0.
  id_t best[2], best_q[2];

  // --------------------------------------------------------------- decode

  logic [21:0] offset;
  logic [31:0] value;
  logic        ok, write, context_id;
  logic        at_priority, at_pending, at_enable, at_threshold, at_claim;
  logic        claim, complete;
  id_t         source, claim_id;

  assign ok     = be inside {8'h0f, 8'hf0} || (we && be == 8'h00);
  assign offset = {addr, be[4], 2'b00};
  assign value  = be[4] ? wdata[63:32] : wdata[31:0];
  assign write  = req && we && ok && be != 8'h00;
  assign source = offset[2+:ID_BITS];

  assign at_priority  = offset < 22'(4 * SOURCES);
  assign at_pending   = offset == 22'h1000;
  assign at_enable    = offset == 22'h2000 || offset == 22'h2080;
  assign at_threshold = offset == 22'h200000 || offset == 22'h201000;
  assign at_claim     = offset == 22'h200004 || offset == 22'h201004;
  assign context_id   = at_enable ? offset[7] : offset[12];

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
      for (int i = 0; i < 2; i++) begin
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
    for (int c = 0; c < 2; c++) begin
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
  always_ff @(posedge clk) for (int c = 0; c < 2; c++) best_q[c] <= rst || claim ? '0 : best[c];

  assign irq_mei = best_q[0] != '0;
  assign irq_sei = best_q[1] != '0;
endmodule
