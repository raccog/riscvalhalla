// Tells the viewer (viewer/) how lines move between the data caches: each transaction of the
// interconnect for a line, what every cache does about it, and on whose behalf it is. It is
// bound into tb_top.sv by the Cargo feature `probe`. src/rtl/lines.rs puts the parts together.
//
// It speaks in the cycle whose end makes the change, as probe.sv does, and of changes only: a
// load that hits, or a store to a line that is modified already, is not among them.
module lines
  import riscv_pkg::*;
#(
    parameter int HARTS = 1,
    parameter int WAYS = 4
) (
    input logic clk,
    input logic rst
);
  // Both in the order of src/rtl/lines.rs.
  typedef enum int {
    SNOOP,     // another's transaction: `from` and `to`, and `extra` is 1 for a reservation
    HIT,       // a store to a line that only this cache has
    SUPPLY,    // the shared cache takes the request, and `extra` says what it has
    DONE,      // the line may be used: `to`, and `extra` is 1 if there is no such memory
    WRITTEN,   // the shared cache is given the line
    GRANT,     // a transaction begins: `extra` is its bus_op_t
    EVICT      // the line that has to go for it, right after GRANT
  } kind_t;
  typedef enum int {
    LOAD,
    STORE,
    RESERVE,     // LR
    CONDITIONAL, // SC
    FAILS,       // an SC that does not store
    ATOMIC,
    ASK,         // a write of no bytes, for CBO.CLEAN and its like
    FETCH_WALK,  // the page-table walker, for a fetch
    DATA_WALK,
    FETCH
  } by_t;

  // `by`, `pc`, `insn` and `fetched` say who wants it, for HIT and GRANT: `pc` is the address
  // to translate for a walk, and to fetch from for a fetch.
  import "DPI-C" function void lines_event(
      input int kind, input int hart, input int from, input int to, input int extra,
      input longint addr, input int by, input longint pc, input int insn, input int fetched);

  // ------------------------------------------------------- each core's side

  by_t         by[2*HARTS];
  longint      pc[2*HARTS];
  int          insn[2*HARTS], fetched[2*HARTS];
  logic        snooped[HARTS], reserved[HARTS], hit[HARTS], installs[HARTS];
  line_state_t held[HARTS], snoop_held[HARTS], victim_held[HARTS];
  logic [63:3] addr[HARTS];
  logic [30:6] victim[HARTS];
  logic        evicts[HARTS];

  for (genvar h = 0; h < HARTS; h++) begin : g_line
    line_state_t [WAYS-1:0] states, snoop_states, victim_states;
    logic        [30:12]    victim_tags[WAYS];
    for (genvar w = 0; w < WAYS; w++) begin : g_way
      assign states[w] = memory.g_hart[h].dcache.match[w]
          ? memory.g_hart[h].dcache.g_way[w].line : LINE_INVALID;
      assign snoop_states[w] = memory.g_hart[h].dcache.snoop_match[w]
          ? memory.g_hart[h].dcache.g_way[w].snoop_state : LINE_INVALID;
      assign victim_states[w] = memory.g_hart[h].dcache.victim[w]
          ? memory.g_hart[h].dcache.g_way[w].line : LINE_INVALID;
      assign victim_tags[w] = memory.g_hart[h].dcache.victim[w]
          ? memory.g_hart[h].dcache.tags[w] : '0;
    end

    always_comb begin
      held[h]        = LINE_INVALID;
      snoop_held[h]  = LINE_INVALID;
      victim_held[h] = LINE_INVALID;
      victim[h]      = {19'b0, memory.g_hart[h].dcache.addr_q[11:6]};
      for (int w = 0; w < WAYS; w++) begin
        held[h]        = line_state_t'(held[h] | states[w]);
        snoop_held[h]  = line_state_t'(snoop_held[h] | snoop_states[w]);
        victim_held[h] = line_state_t'(victim_held[h] | victim_states[w]);
        victim[h][30:12] |= victim_tags[w];
      end
    end

    assign addr[h]     = memory.g_hart[h].dcache.addr_q;
    assign snooped[h]  = memory.g_hart[h].dcache.snoop_now;
    assign reserved[h] = memory.g_hart[h].dcache.reserved_here;
    assign hit[h]      = memory.g_hart[h].dcache.answer_hit && memory.g_hart[h].dcache.writes
        && held[h] != LINE_MODIFIED;
    assign installs[h] = memory.g_hart[h].dcache.install;
    // One that is here already, but shared, stays where it is.
    assign evicts[h]   = held[h] == LINE_INVALID && victim_held[h] != LINE_INVALID;

    always_comb begin
      // An access under way is that of the instruction in commit: the memory stage passes its
      // instruction on as it sends the request.
      pc[h]      = g_hart[h].core.c_q.c.pc;
      insn[h]    = g_hart[h].core.c_q.c.insn;
      fetched[h] = g_hart[h].core.c_q.c.fetched;
      unique case (memory.g_hart[h].dcache.op_q)
        DMEM_LR:  by[h] = RESERVE;
        DMEM_SC:  by[h] = memory.g_hart[h].dcache.resp_sc_fail ? FAILS : CONDITIONAL;
        DMEM_AMO: by[h] = ATOMIC;
        default:
        if (!memory.g_hart[h].dcache.we_q) by[h] = LOAD;
        else by[h] = memory.g_hart[h].dcache.be_q == '0 ? ASK : STORE;
      endcase
      if (g_hart[h].core.dmem_for_ptw_q) begin
        by[h]      = g_hart[h].core.ptw.for_fetch_q ? FETCH_WALK : DATA_WALK;
        pc[h]      = {{25{g_hart[h].core.ptw.vpn_q[38]}}, g_hart[h].core.ptw.vpn_q, 12'b0};
        insn[h]    = 0;
        fetched[h] = 0;
      end
      by[HARTS+h]      = FETCH;
      pc[HARTS+h]      = {memory.g_hart[h].icache.addr_q, 3'b0};
      insn[HARTS+h]    = 0;
      fetched[HARTS+h] = 0;
    end
  end

  // ------------------------------------------------------------- the events

  // The transaction under way.
  longint line_q, wanted;
  assign line_q = {CACHEABLE, memory.coherent_bus.req_q.addr[30:6], 6'b0};
  assign wanted = {memory.coherent_bus.chosen.addr, 3'b0};

  function automatic line_state_t left(bus_op_t op, line_state_t from);
    if (op == BUS_FETCH) return from;
    return op == BUS_READ && from != LINE_INVALID ? LINE_SHARED : LINE_INVALID;
  endfunction

  always_ff @(posedge clk)
    if (!rst) begin
      for (int h = 0; h < HARTS; h++)
        if (snooped[h])
          lines_event(SNOOP, h, 32'(snoop_held[h]),
                      32'(left(memory.coherent_bus.snoop_op, snoop_held[h])),
                      32'(reserved[h]), line_q, 0, 0, 0, 0);
      for (int h = 0; h < HARTS; h++)
        if (hit[h])
          lines_event(HIT, h, 32'(held[h]), 32'(LINE_MODIFIED), 0, {addr[h], 3'b0},
                      by[h], pc[h], insn[h], fetched[h]);
      // One that is being read ahead already may do.
      if (memory.l2.up_req_ready && !memory.l2.up_req_we)
        lines_event(SUPPLY, 0, 0, 0, memory.l2.u_read_hit ? 0 : memory.l2.u_join ? 1 : 2,
                    line_q, 0, 0, 0, 0);
      for (int p = 0; p < 2 * HARTS; p++)
        if (memory.coherent_bus.done[p] && memory.coherent_bus.req_q.op != BUS_IO)
          lines_event(DONE, p % HARTS, 0,
                      p < HARTS && installs[p%HARTS] ? 32'(memory.coherent_bus.done_state) : 0,
                      32'(memory.coherent_bus.done_err), line_q, 0, 0, 0, 0);
      if (memory.l2.up_req_ready && memory.l2.up_req_we)
        lines_event(WRITTEN, 0, 0, 0, 0,
                    {CACHEABLE, memory.l2.up_req_addr[30:6], 6'b0}, 0, 0, 0, 0);
      for (int p = 0; p < 2 * HARTS; p++)
        if (memory.coherent_bus.grant[p] && memory.coherent_bus.chosen.op != BUS_IO) begin
          lines_event(GRANT, p % HARTS, 0, 0, 32'(memory.coherent_bus.chosen.op), wanted,
                      by[p], pc[p], insn[p], fetched[p]);
          if (p < HARTS && evicts[p%HARTS])
            lines_event(EVICT, p, 32'(victim_held[p%HARTS]), 0, 0,
                        {CACHEABLE, victim[p%HARTS], 6'b0}, 0, 0, 0, 0);
        end
    end
endmodule

bind tb_top lines #(
    .HARTS(HARTS),
    .WAYS(WAYS)
) lines (.clk, .rst);
