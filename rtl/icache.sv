// A core's instruction cache. It answers a hit in the cycle after the request, and
// takes the next request in that same cycle. A miss is answered as soon as its
// doubleword comes. While the rest of the line does, what is in the cache and what has
// come already is a hit as well, and a second miss waits.
//
// It is not coherent. `flush`, for FENCE.I, empties it, and what it reads after
// that is as new as the data caches of all cores.
module icache
  import riscv_pkg::*;
#(
    parameter int WAYS = 4
) (
    input logic clk,
    input logic rst,
    input logic flush,

    // The core's instruction bus; see core.sv.
    input  logic        req_valid,
    output logic        req_ready,
    input  logic [63:3] req_addr,
    output logic        resp_valid,
    output logic [63:0] resp_rdata,
    output logic        resp_err,

    // As in dcache.sv.
    output logic        bus_valid,
    output bus_req_t    bus_req,
    input  logic        bus_grant,
    input  logic        fill_valid,
    input  logic [2:0]  fill_word,
    input  logic [63:0] fill_data,
    input  logic        done,
    input  logic        done_err
);
  typedef enum logic [1:0] {
    LOOKUP,
    REQUEST,
    WAIT
  } state_t;

  state_t              state_q;
  logic                valid_q;
  logic [63:3]         addr_q;
  logic                data_ready_q;  // the RAMs' outputs are of its address
  logic [2:0]          plru_q[CACHE_SETS];

  // The line on its way, or the last to come.
  logic [30:6]         fill_line_q;
  logic                fill_io_q;     // not a line, but one doubleword
  logic                flushed_q;     // since it was asked for
  logic                missed_q;      // what asked for it has no answer yet
  logic [7:0]          came_q;        // its doublewords
  logic                read_came_q;   // the RAMs' outputs are from after this one came
  logic                filling, in_fill, answer_early;

  logic [WAYS-1:0]     match, way_hit, present, victim, fill_way_q;
  logic                cacheable, accept, install, answer_hit, answer_done, reread;
  logic [8:0]          raddr;
  logic [63:0]         way_rdata[WAYS];

  assign cacheable = addr_q[63:31] == CACHEABLE;
  assign install   = done && !fill_io_q && !done_err && !flush && !flushed_q;
  assign filling   = state_q == WAIT && !flushed_q && !done_err;
  assign in_fill   = cacheable && !fill_io_q && addr_q[30:6] == fill_line_q;

  for (genvar w = 0; w < WAYS; w++) begin : g_way
    (* ram_style = "distributed" *)logic [30:12] tag_q[CACHE_SETS];
    logic [CACHE_SETS-1:0] present_q;

    assign present[w] = present_q[addr_q[11:6]];
    assign match[w]   = present[w] && tag_q[addr_q[11:6]] == addr_q[30:12];

    always_ff @(posedge clk) begin
      if (rst || flush) present_q <= '0;
      else if (bus_grant && cacheable && victim[w]) present_q[addr_q[11:6]] <= 1'b0;
      else if (install && fill_way_q[w]) present_q[fill_line_q[11:6]] <= 1'b1;
      if (install && fill_way_q[w]) tag_q[fill_line_q[11:6]] <= fill_line_q[30:12];
    end

    cache_ram ram (
        .clk,
        .raddr,
        .rdata(way_rdata[w]),
        .we({8{fill_valid && fill_way_q[w]}}),
        .waddr({fill_line_q[11:6], fill_word}),
        .wdata(fill_data)
    );
  end

  assign way_hit      = filling && in_fill ? fill_way_q : match;
  assign answer_hit   = state_q != REQUEST && valid_q && cacheable && way_hit != '0 && data_ready_q
      && (read_came_q || !in_fill);
  assign answer_early = filling && valid_q && in_fill && fill_valid && fill_word == addr_q[5:3];
  assign answer_done  = state_q == WAIT && missed_q && done && (fill_io_q || done_err);
  assign resp_valid   = answer_hit || answer_early || answer_done;
  assign resp_err     = state_q == WAIT && missed_q && done_err;

  always_comb begin
    resp_rdata = answer_early || answer_done ? fill_data : '0;
    for (int w = 0; w < WAYS; w++)
      resp_rdata = resp_rdata | (way_rdata[w] & {64{way_hit[w] && answer_hit && !answer_early}});
  end

  always_comb begin
    if (present != '1) victim = ~present & (present + 1'b1);
    else victim = WAYS'(1) << plru_victim(plru_q[addr_q[11:6]]);
  end

  // Noted a cycle late, as in dcache.sv.
  logic            used_q;
  logic [11:6]     used_set_q;
  logic [WAYS-1:0] used_way_q;

  always_ff @(posedge clk) begin
    used_q     <= answer_hit || answer_early;
    used_set_q <= addr_q[11:6];
    used_way_q <= way_hit;
    if (used_q) plru_q[used_set_q] <= plru_touch(plru_q[used_set_q], onehot4_index(used_way_q));
  end

  assign bus_valid = state_q == REQUEST;
  assign bus_req   = '{
      op: cacheable ? BUS_FETCH : BUS_IO,
      addr: addr_q,
      we: 1'b0,
      be: '1,
      wdata: '0,
      evict: 1'b0,
      victim: '0
  };

  assign reread    = valid_q && !answer_early && !(data_ready_q && (read_came_q || !in_fill));
  assign raddr     = reread ? addr_q[11:3] : req_addr[11:3];
  assign req_ready = !valid_q || answer_hit || answer_early;
  assign accept    = req_valid && req_ready;

  always_ff @(posedge clk) begin
    if (rst) begin
      state_q  <= LOOKUP;
      valid_q  <= 1'b0;
      missed_q <= 1'b0;
    end else begin
      if (accept) valid_q <= 1'b1;
      else if (resp_valid) valid_q <= 1'b0;

      unique case (state_q)
        LOOKUP:  if (valid_q && !(cacheable && match != '0)) state_q <= REQUEST;
        REQUEST: if (bus_grant) state_q <= WAIT;
        default: if (done) state_q <= LOOKUP;
      endcase

      if (bus_grant) missed_q <= 1'b1;
      else if (resp_valid || done) missed_q <= 1'b0;
    end

    if (accept) addr_q <= req_addr;
    data_ready_q <= accept || reread;
    read_came_q  <= came_q[raddr[2:0]] && !bus_grant;
    if (fill_valid) came_q[fill_word] <= 1'b1;
    if (bus_grant) begin
      fill_way_q  <= victim;
      fill_line_q <= addr_q[30:6];
      fill_io_q   <= !cacheable;
      came_q      <= '0;
      flushed_q   <= flush;
    end else if (flush) flushed_q <= 1'b1;
  end
endmodule
