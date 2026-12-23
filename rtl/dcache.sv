// A core's data cache: write-back, and coherent with the others (MESI) through
// coherent_bus.sv. It takes one access at a time from the core and answers a hit
// in the next cycle.
//
// Accesses take effect in the cycle they are answered, with the line in a state
// that allows it. So all accesses to a line, by all cores, have one order.
//
// A snoop looks the tags and states up in one cycle, in which an access waits. Snoops wait in turn, for a few cycles only, while
//  - a line that has just come is still to be used, or two caches could take it
//    from each other for ever;
//  - an AMO has read and not yet written. The core must send the write next.
module dcache
  import riscv_pkg::*;
#(
    parameter int WAYS = 4
) (
    input logic clk,
    input logic rst,

    // The core's data bus; see core.sv.
    input  logic        req_valid,
    output logic        req_ready,
    input  logic        req_we,
    input  dmem_op_t    req_op,
    input  logic [63:3] req_addr,
    input  logic [7:0]  req_be,
    input  logic [63:0] req_wdata,
    output logic        resp_valid,
    output logic [63:0] resp_rdata,
    output logic        resp_err,
    output logic        resp_sc_fail,

    // A transaction, which may change until it is granted.
    output logic     bus_valid,
    output bus_req_t bus_req,
    input  logic     bus_grant,

    // Its answer: the words of a line in order, then `done`, perhaps with the last
    // of them. The answer to BUS_IO comes on `fill_data` with `done`.
    input logic        fill_valid,
    input logic [2:0]  fill_word,
    input logic [63:0] fill_data,
    input logic        done,
    input logic        done_err,    // there is no such memory
    input line_state_t done_state,

    // Someone else's transaction, held until everyone's `snoop_done`. A cache that
    // had the line modified sends it after that.
    input  logic        snoop_valid,
    input  bus_op_t     snoop_op,
    input  logic [30:6] snoop_line,
    output logic        snoop_done,
    output logic        snoop_shared,  // the line may not be had alone
    output logic        snoop_dirty,

    // A line on its way out, evicted or snooped: eight words without a pause.
    output logic        out_valid,
    output logic [63:0] out_data
);
  localparam int WAY_BITS = $clog2(WAYS);
  localparam int SET_BITS = $clog2(CACHE_SETS);

  typedef enum logic [1:0] {
    LOOKUP,
    REQUEST,
    WAIT
  } state_t;

  state_t state_q;

  // ----------------------------------------------------------- the access

  logic        valid_q, we_q;
  dmem_op_t    op_q;
  logic [63:3] addr_q;
  logic [7:0]  be_q;
  logic [63:0] wdata_q;
  logic        data_ready_q;  // the RAMs' outputs are of its address

  logic        cacheable, writes, owns, accept, answer_hit, init_q;
  logic        reserved_q, reserved_here;
  logic [31:6] reserved_line_q;

  assign cacheable = addr_q[63:31] == CACHEABLE;
  // The core has compared the address with that of the LR. What it does not know
  // is whether another core has written to the line since.
  assign resp_sc_fail = op_q == DMEM_SC && !reserved_q;
  assign writes       = we_q && be_q != '0 && !resp_sc_fail;
  // Whatever else asks about an address, a failed SC included, must not take the
  // line from others: that could stop another core's SC from ever succeeding.
  assign owns         = writes || op_q == DMEM_AMO;

  // A line can leave this cache while it is reserved. Nobody else may then have
  // it alone, since they could write to it without our hearing of it.
  assign reserved_here = reserved_q && reserved_line_q == {1'b1, snoop_line};

  // --------------------------------------------------------- tags, states

  logic                snoop_now, replay_q, locked_q;
  logic [SET_BITS-1:0] index, init_set_q;
  logic [WAYS-1:0]     match, allowed, modified, free, snoop_match, snoop_modified;
  logic [WAYS-1:0]     victim, fill_way_q;
  logic                out_active_q;  // reading a line to send it out
  logic                send_q;        // to do that when the snoop is over
  logic [WAY_BITS-1:0] next_victim_q;
  logic [30:12]        tags[WAYS];

  // The interconnect keeps `snoop_valid` low between transactions, and has
  // nothing to do with a snoop in one of our own.
  assign snoop_now = snoop_valid && !snoop_done && !replay_q && !locked_q && !init_q;
  assign index     = init_q ? init_set_q : snoop_now ? snoop_line[11:6] : addr_q[11:6];

  logic [WAYS-1:0] state_we;
  line_state_t     state_next;
  logic            install;

  assign install = done && cacheable && !done_err;

  for (genvar w = 0; w < WAYS; w++) begin : g_way
    // Two LUT RAMs. Reset clears the states, a set in each cycle. The access has a
    // read port of its own, straight from its address: whether it hits decides if the
    // whole pipeline moves, so nothing may come before the lookup.
    logic [30:12] tag_q[CACHE_SETS];
    line_state_t  line_q[CACHE_SETS];
    line_state_t  line, snoop_state;
    logic         same_tag;

    assign tags[w]     = tag_q[addr_q[11:6]];
    assign line        = line_q[addr_q[11:6]];
    assign same_tag    = tags[w] == addr_q[30:12];
    assign match[w]    = line != LINE_INVALID && same_tag;
    assign allowed[w]  = (owns ? line inside {LINE_MODIFIED, LINE_EXCLUSIVE} : line != LINE_INVALID)
        && same_tag;
    assign modified[w] = line == LINE_MODIFIED;
    assign free[w]     = line == LINE_INVALID;

    assign snoop_state       = line_q[index];
    assign snoop_match[w]    = snoop_state != LINE_INVALID && tag_q[index] == snoop_line[30:12];
    assign snoop_modified[w] = snoop_match[w] && snoop_state == LINE_MODIFIED;

    always_ff @(posedge clk) begin
      if (install && fill_way_q[w]) tag_q[index] <= addr_q[30:12];
      if (state_we[w]) line_q[index] <= state_next;
    end
  end

  logic hit, lookup;
  assign hit    = allowed != '0;
  assign lookup = state_q == LOOKUP && valid_q && !snoop_now && !out_active_q;

  assign answer_hit = lookup && cacheable && hit && (we_q || data_ready_q);
  assign resp_valid = answer_hit || (state_q == WAIT && done && (!cacheable || done_err));
  assign resp_err   = state_q == WAIT && done_err;

  // A line that is here and shared stays where it is. Otherwise take a free way, or
  // else the next in turn.
  always_comb begin
    if (match != '0) victim = match;
    else if (free != '0) victim = free & (~free + 1'b1);
    else victim = WAYS'(1) << next_victim_q;
  end

  always_comb begin
    state_we   = '0;
    state_next = LINE_INVALID;
    if (init_q) state_we = '1;
    else if (snoop_now) begin
      if (snoop_op == BUS_READ) state_next = LINE_SHARED;
      if (snoop_op != BUS_FETCH) state_we = snoop_match;
    end else if (answer_hit && writes) begin
      state_we   = match;
      state_next = LINE_MODIFIED;
    end else if (bus_grant && cacheable && match == '0) state_we = victim;
    else if (install) begin
      state_we   = fill_way_q;
      state_next = done_state;
    end
  end

  // -------------------------------------------------------- transactions

  assign bus_valid = state_q == REQUEST;

  always_comb begin
    bus_req = '{
        op: BUS_READ,
        addr: addr_q,
        we: we_q,
        be: resp_sc_fail ? 8'b0 : be_q,
        wdata: wdata_q,
        evict: cacheable && (victim & modified) != '0,
        victim: '0
    };
    // While we wait, others may have taken the line, or our reservation.
    if (!cacheable) bus_req.op = BUS_IO;
    else if (match != '0) bus_req.op = BUS_UPGRADE;
    else if (owns) bus_req.op = BUS_WRITE;
    for (int w = 0; w < WAYS; w++)
      if (victim[w]) bus_req.victim = bus_req.victim | {tags[w], addr_q[11:6]};
  end

  // ------------------------------------------------------------- the data

  logic [2:0]          out_word_q;
  logic [SET_BITS-1:0] out_set_q;
  logic [WAYS-1:0]     out_way_q;
  logic                reread;
  logic [8:0]          raddr, waddr;
  logic [63:0]         wdata, rdata;
  logic [7:0]          byte_we;
  logic [WAYS-1:0]     way_we, way_re;
  logic [63:0]         way_rdata[WAYS];

  assign reread = valid_q && !we_q && !data_ready_q;
  assign waddr  = fill_valid ? {addr_q[11:6], fill_word} : addr_q[11:3];
  assign wdata  = fill_valid ? fill_data : wdata_q;

  always_comb begin
    if (out_active_q) raddr = {out_set_q, out_word_q};
    else if (reread) raddr = addr_q[11:3];
    else raddr = req_addr[11:3];

    byte_we = '0;
    way_we  = match;
    if (fill_valid && cacheable) begin
      byte_we = '1;
      way_we  = fill_way_q;
    end else if (answer_hit && writes) byte_we = be_q;
  end

  for (genvar w = 0; w < WAYS; w++) begin : g_data
    cache_ram ram (
        .clk,
        .raddr,
        .rdata(way_rdata[w]),
        .we(byte_we & {8{way_we[w]}}),
        .waddr,
        .wdata
    );
  end

  assign way_re = out_valid ? out_way_q : match;

  always_comb begin
    rdata = '0;
    for (int w = 0; w < WAYS; w++) rdata = rdata | (way_rdata[w] & {64{way_re[w]}});
  end

  assign out_data   = rdata;
  assign resp_rdata = cacheable ? rdata : fill_data;

  // -------------------------------------------------------------- control

  // The RAMs would give a load the data from before a store that is being made in
  // the same cycle.
  logic after_store;
  assign after_store = valid_q && we_q && !req_we && req_addr[11:3] == addr_q[11:3];

  assign req_ready = state_q == LOOKUP && !init_q && !out_active_q && !after_store
      && (!valid_q || answer_hit);
  assign accept = req_valid && req_ready;

  always_ff @(posedge clk) begin
    if (rst) begin
      state_q      <= LOOKUP;
      valid_q      <= 1'b0;
      init_q       <= 1'b1;
      init_set_q   <= '0;
      replay_q     <= 1'b0;
      locked_q     <= 1'b0;
      reserved_q   <= 1'b0;
      out_active_q <= 1'b0;
      out_valid    <= 1'b0;
      send_q       <= 1'b0;
      snoop_done   <= 1'b0;
    end else begin
      if (accept) valid_q <= 1'b1;
      else if (resp_valid) valid_q <= 1'b0;

      unique case (state_q)
        LOOKUP:  if (lookup && !(cacheable && hit)) state_q <= REQUEST;
        REQUEST: if (bus_grant) state_q <= WAIT;
        default: if (done) state_q <= LOOKUP;
      endcase

      init_set_q <= init_set_q + 1'b1;
      if (init_set_q == '1) init_q <= 1'b0;

      if (install) replay_q <= 1'b1;
      else if (answer_hit) replay_q <= 1'b0;
      if (answer_hit) locked_q <= op_q == DMEM_AMO && !we_q;

      if (resp_valid && !resp_err && op_q == DMEM_LR) reserved_q <= 1'b1;
      else if (resp_valid && !resp_err && op_q == DMEM_SC) reserved_q <= 1'b0;
      else if (snoop_now && snoop_op inside {BUS_WRITE, BUS_UPGRADE} && reserved_here)
        reserved_q <= 1'b0;

      // The line leaves in the cycles after its state has changed.
      out_valid <= out_active_q;
      if (out_active_q && out_word_q == '1) out_active_q <= 1'b0;
      if (bus_grant && bus_req.evict) out_active_q <= 1'b1;
      if (send_q && !snoop_valid) out_active_q <= 1'b1;
      if (snoop_now) send_q <= snoop_modified != '0;
      else if (!snoop_valid) send_q <= 1'b0;

      if (!snoop_valid) snoop_done <= 1'b0;
      else if (snoop_now) snoop_done <= 1'b1;
    end

    if (accept) begin
      we_q    <= req_we;
      op_q    <= req_op;
      addr_q  <= req_addr;
      be_q    <= req_be;
      wdata_q <= req_wdata;
    end
    data_ready_q <= !out_active_q && (accept || (reread && state_q == LOOKUP));

    if (bus_grant) begin
      fill_way_q <= victim;
      if (cacheable && free == '0 && match == '0) next_victim_q <= next_victim_q + 1'b1;
    end
    if (rst) next_victim_q <= '0;

    out_word_q <= out_active_q ? out_word_q + 3'd1 : '0;
    if (snoop_now || bus_grant) begin
      out_set_q <= index;
      out_way_q <= snoop_now ? snoop_match : victim;
    end

    // An LR that fails leaves the reservation before it, which goes on being watched.
    if (resp_valid && !resp_err && op_q == DMEM_LR) reserved_line_q <= addr_q[31:6];
    if (snoop_now) begin
      snoop_shared <= snoop_match != '0 || reserved_here;
      snoop_dirty  <= snoop_modified != '0;
    end
  end
endmodule
