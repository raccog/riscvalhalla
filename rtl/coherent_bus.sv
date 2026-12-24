// Joins the caches of all cores to memory and devices, and keeps the data caches
// coherent. It carries out one transaction at a time, which gives them an order:
//
//   grant   a requester's turn; if it evicts a line, that begins to come in
//   snoop   all other data caches give up the line, or share it, and say
//           whether they had it modified
//   data    from the cache that had, or else from memory
//   write   the evicted line to memory, and one that was modified and is now shared
//
// Lines travel a doubleword a cycle, like the block RAMs they come from, and from the
// one that was asked for on and round. All in the same order, so that a cache can read a
// line that it evicts just ahead of the one that takes its place.
module coherent_bus
  import riscv_pkg::*;
#(
    parameter int HARTS = 1,
    localparam int PORTS = 2 * HARTS
) (
    input logic clk,
    input logic rst,

    // The data caches, then the instruction caches; see dcache.sv.
    input  logic     [PORTS-1:0] req_valid,
    input  bus_req_t [PORTS-1:0] req,
    output logic     [PORTS-1:0] grant,
    output logic     [PORTS-1:0] fill_valid,
    output logic     [2:0]       fill_word,
    output logic     [63:0]      fill_data,
    output logic     [PORTS-1:0] done,
    output logic                 done_err,
    output line_state_t          done_state,

    output logic    [HARTS-1:0]       snoop_valid,
    output bus_op_t                   snoop_op,
    output logic    [30:3]            snoop_addr,  // the doubleword to send first
    input  logic    [HARTS-1:0]       snoop_done,
    input  logic    [HARTS-1:0]       snoop_shared,
    input  logic    [HARTS-1:0]       snoop_dirty,
    input  logic    [HARTS-1:0]       out_valid,
    input  logic    [HARTS-1:0][63:0] out_data,

    // Memory, or the cache before it, reads and writes whole lines. The eight
    // doublewords of a line follow its request: those read when memory likes, from the
    // one at the address on and round, and with `mem_rerr` if there is no memory there;
    // and those written from the first on, when both sides are ready.
    output logic        mem_req_valid,
    input  logic        mem_req_ready,
    output logic        mem_req_we,
    output logic [30:3] mem_req_addr,
    input  logic        mem_rvalid,
    input  logic [63:0] mem_rdata,
    input  logic        mem_rerr,
    output logic        mem_wvalid,
    input  logic        mem_wready,
    output logic [63:0] mem_wdata,

    // Everything that is not cached. A request leaves once and is answered once,
    // in a later cycle. A write of no bytes only asks whether it would be allowed.
    // Fetches are speculative: a device with side effects must refuse them.
    output logic        io_req_valid,
    input  logic        io_req_ready,
    output logic        io_req_fetch,
    output logic        io_req_we,
    output logic [63:0] io_req_addr,
    output logic [7:0]  io_req_be,
    output logic [63:0] io_req_wdata,
    input  logic        io_resp_valid,
    input  logic [63:0] io_resp_rdata,
    input  logic        io_resp_err,

    output logic idle
);
  typedef enum logic [2:0] {
    IDLE,
    SNOOP,
    MEM_READ,
    DATA,
    IO_REQUEST,
    IO_WAIT,
    MEM_WRITE,
    WRITE_DATA
  } state_t;

  state_t             state_q;
  /* verilator lint_off UNUSEDSIGNAL */  // `evict` is kept in evict_q
  bus_req_t           req_q;
  /* verilator lint_on UNUSEDSIGNAL */
  bus_req_t           chosen;
  logic   [PORTS-1:0] port_q;       // whose transaction it is
  logic   [HARTS-1:0] data_port;    // the same, if it is a data cache
  assign data_port = port_q[HARTS-1:0];

  // ---------------------------------------------------------- arbitration

  // The first requester after the last one served, going round.
  logic [PORTS-1:0] later_q, candidates;

  always_comb begin
    candidates = (req_valid & later_q) != '0 ? req_valid & later_q : req_valid;
    grant      = state_q == IDLE ? candidates & (~candidates + 1'b1) : '0;
    chosen     = '0;
    for (int i = 0; i < PORTS; i++)
      chosen = chosen | (req[i] & {$bits(bus_req_t){grant[i]}});
  end

  // -------------------------------------------------------------- snooping

  logic snooped, dirty, from_cache_q, shared_q;

  assign snoop_valid = state_q == SNOOP ? ~data_port : '0;
  assign snoop_op    = req_q.op;
  assign snoop_addr  = req_q.addr[30:3];
  assign snooped     = (snoop_done | data_port) == '1;
  assign dirty       = (snoop_dirty & ~data_port) != '0;

  // ------------------------------------------------------------- the data

  logic        word_valid, last_word, evict_valid;
  logic [2:0]  word_q, words_q;
  logic [63:0] word, evict_word;

  always_comb begin
    word       = from_cache_q ? '0 : mem_rdata;
    evict_word = '0;
    for (int h = 0; h < HARTS; h++)
      if (data_port[h]) evict_word = evict_word | out_data[h];
      else if (from_cache_q) word = word | (out_data[h] & {64{out_valid[h]}});
  end

  assign evict_valid = (out_valid & data_port) != '0;
  assign word_valid  = state_q == DATA
      && (from_cache_q ? (out_valid & ~data_port) != '0 : mem_rvalid);
  assign last_word   = word_valid && words_q == '1;

  // Lines on their way to memory: one evicted, and one passed from cache to cache.
  // They wait until the requester has its data.
  logic        evict_q, copy_q;
  logic [2:0]  evict_word_q, write_word_q;
  logic [63:0] evict_data[LINE_WORDS];
  logic [63:0] copy_data[LINE_WORDS];

  always_ff @(posedge clk) begin
    if (evict_valid) evict_data[evict_word_q] <= evict_word;
    if (word_valid && from_cache_q) copy_data[word_q] <= word;
  end

  assign mem_req_valid = state_q inside {MEM_READ, MEM_WRITE};
  assign mem_req_we    = state_q == MEM_WRITE;
  // While the others are snooped this has the address already, for a cache that looks
  // it up.
  assign mem_req_addr  = !mem_req_we ? req_q.addr[30:3]
      : {evict_q ? req_q.victim : req_q.addr[30:6], 3'b0};
  assign mem_wvalid    = state_q == WRITE_DATA;
  assign mem_wdata     = evict_q ? evict_data[write_word_q] : copy_data[write_word_q];

  assign io_req_valid = state_q == IO_REQUEST;
  assign io_req_fetch = data_port == '0;
  assign io_req_we    = req_q.we;
  assign io_req_addr  = {req_q.addr, 3'b000};
  assign io_req_be    = req_q.be;
  assign io_req_wdata = req_q.wdata;

  // -------------------------------------------------------------- control

  logic writes_left;
  assign writes_left = evict_q || copy_q;
  assign idle        = state_q == IDLE;

  always_ff @(posedge clk) begin
    fill_valid <= word_valid ? port_q : '0;
    fill_word  <= word_q;
    fill_data  <= state_q == DATA ? word : io_resp_rdata;
    done       <= '0;

    unique case (state_q)
      IDLE: begin
        req_q        <= chosen;
        port_q       <= grant;
        evict_q      <= chosen.evict;
        copy_q       <= 1'b0;
        done_err     <= 1'b0;
        word_q       <= chosen.addr[5:3];
        words_q      <= '0;
        evict_word_q <= chosen.addr[5:3];
        write_word_q <= '0;
        if (grant != '0) begin
          later_q <= ~(grant | (grant - 1'b1));
          state_q <= chosen.op == BUS_IO ? IO_REQUEST : SNOOP;
        end
      end
      SNOOP: begin
        from_cache_q <= dirty;
        shared_q     <= (snoop_shared & ~data_port) != '0;
        copy_q       <= dirty && req_q.op == BUS_READ;
        if (snooped) begin
          if (req_q.op == BUS_UPGRADE) begin
            done    <= port_q;
            state_q <= IDLE;
          end else state_q <= dirty ? DATA : MEM_READ;
        end
      end
      MEM_READ: if (mem_req_ready) state_q <= DATA;
      DATA: begin
        if (word_valid) begin
          word_q  <= word_q + 3'd1;
          words_q <= words_q + 3'd1;
          if (!from_cache_q && mem_rerr) done_err <= 1'b1;
        end
        if (last_word) begin
          done    <= port_q;
          state_q <= writes_left ? MEM_WRITE : IDLE;
        end
      end
      IO_REQUEST: if (io_req_ready) state_q <= IO_WAIT;
      IO_WAIT:
      if (io_resp_valid) begin
        done     <= port_q;
        done_err <= io_resp_err;
        state_q  <= IDLE;
      end
      MEM_WRITE: if (mem_req_ready) state_q <= WRITE_DATA;
      WRITE_DATA:
      if (mem_wready) begin
        write_word_q <= write_word_q + 3'd1;
        if (write_word_q == '1) begin
          if (evict_q) evict_q <= 1'b0;
          else copy_q <= 1'b0;
          state_q <= evict_q && copy_q ? MEM_WRITE : IDLE;
        end
      end
    endcase
    if (evict_valid) evict_word_q <= evict_word_q + 3'd1;

    if (rst) begin
      state_q <= IDLE;
      later_q <= '0;
      done    <= '0;
    end
  end

  // One that will write has the line modified from the start.
  always_comb begin
    if (req_q.op != BUS_READ) done_state = LINE_MODIFIED;
    else done_state = shared_q ? LINE_SHARED : LINE_EXCLUSIVE;
  end
endmodule
