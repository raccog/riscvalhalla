// The second-level cache, which stands between coherent_bus.sv and memory and so has
// one for all cores. It knows nothing of coherence: to the bus it is memory, only
// faster. It is write-back, with 64-byte lines, and need not hold what the caches
// before it do.
//
// A line read is followed by the next one, ahead of any request, if that is in the
// same 4 KiB; and so it goes on for as long as what was read ahead is used.
//
// Reading memory takes long, and the rest is kept out of its way:
//  - Two reads can be under way: what was asked for, and one ahead. Their words come
//    in that order. A tag is written when its line is asked for, so any hit has to
//    look whether the line is still on its way (`arriving`).
//  - A modified line that has to go is copied to a buffer while memory looks for its
//    successor, and is written after that. Reads of other lines may overtake it.
//  - A line's words come from the one wanted on, and round.
module l2cache
  import riscv_pkg::*;
#(
    parameter int SETS = 1024  // of four lines each
) (
    input logic clk,
    input logic rst,

    // From the bus: whole lines, one after another; see coherent_bus.sv.
    input  logic        up_req_valid,
    output logic        up_req_ready,
    input  logic        up_req_we,
    input  logic [30:3] up_req_addr,  // the first word wanted
    output logic        up_rvalid,
    output logic [63:0] up_rdata,
    output logic        up_rerr,
    input  logic        up_wvalid,
    output logic        up_wready,
    input  logic [63:0] up_wdata,

    // To memory; see memory_system.sv.
    output logic        mem_req_valid,
    input  logic        mem_req_ready,
    output logic [30:3] mem_req_addr,
    input  logic        mem_rvalid,
    input  logic [63:0] mem_rdata,
    input  logic        mem_rerr,
    output logic        mem_wvalid,
    input  logic        mem_wready,
    output logic [30:6] mem_wline,
    output logic [63:0] mem_wdata,

    output logic quiet  // nothing is on its way to or from memory
);
  localparam int WAYS = 4;
  localparam int SET_BITS = $clog2(SETS);
  localparam int TAG_LOW = 6 + SET_BITS;

  typedef logic [SET_BITS-1:0] set_t;
  typedef logic [1:0] way_t;

  typedef struct packed {
    logic              valid;
    logic              dirty;
    logic              ahead;  // read ahead, and not yet asked for
    logic [30:TAG_LOW] tag;
  } entry_t;

  // ---------------------------------------------------------------- tags

  // Two copies of the tags, in block RAM: one looks up what the bus asks for, and the
  // other what to read ahead. What comes out is right if the same set was looked up in
  // the cycle before, and no tag written.
  logic             init_q, tag_we;
  set_t             init_set_q, tag_set;
  way_t             tag_way;
  entry_t           tag_new;

  logic      [30:6] u_line, p_line_q;
  set_t             u_set, p_set, u_set_q, p_set_q;
  logic             tag_we_q, u_fresh, p_fresh;
  entry_t           u_entry[WAYS], p_entry[WAYS];
  logic  [WAYS-1:0] u_match, p_match, u_free, p_free;

  assign u_line = up_req_addr[30:6];
  assign u_set  = u_line[6+:SET_BITS];
  assign p_set  = p_line_q[6+:SET_BITS];

  for (genvar w = 0; w < WAYS; w++) begin : g_way
    logic we;
    assign we = init_q || (tag_we && tag_way == way_t'(w));

    block_ram #(
        .WIDTH($bits(entry_t)),
        .DEPTH(SETS)
    ) tags (
        .clk,
        .raddr(u_set),
        .rdata(u_entry[w]),
        .we,
        .waddr(tag_set),
        .wdata(tag_new)
    );

    block_ram #(
        .WIDTH($bits(entry_t)),
        .DEPTH(SETS)
    ) tags_copy (
        .clk,
        .raddr(p_set),
        .rdata(p_entry[w]),
        .we,
        .waddr(tag_set),
        .wdata(tag_new)
    );

    assign u_match[w] = u_entry[w].valid && u_entry[w].tag == u_line[30:TAG_LOW];
    assign p_match[w] = p_entry[w].valid && p_entry[w].tag == p_line_q[30:TAG_LOW];
    assign u_free[w]  = !u_entry[w].valid;
    assign p_free[w]  = !p_entry[w].valid;
  end

  always_ff @(posedge clk) begin
    u_set_q  <= u_set;
    p_set_q  <= p_set;
    tag_we_q <= tag_we || init_q;
  end
  assign u_fresh = u_set_q == u_set && !tag_we_q;
  assign p_fresh = p_set_q == p_set && !tag_we_q;

  // Where a line is, or else where it will go.
  logic   [2:0] plru_q[SETS];
  logic   [2:0] u_plru, p_plru;
  way_t         u_way, p_way;
  entry_t       u_old;
  /* verilator lint_off UNUSEDSIGNAL */  // `ahead` does not matter in one that goes
  entry_t       p_old;
  /* verilator lint_on UNUSEDSIGNAL */
  logic         u_hit, p_hit;

  assign u_plru = plru_q[u_set];
  assign p_plru = plru_q[p_set];
  assign u_hit  = u_match != '0;
  assign p_hit  = p_match != '0;
  assign u_way  = u_hit ? onehot4_index(u_match)
                : u_free != '0 ? onehot4_index(u_free & (~u_free + 1'b1)) : plru_victim(u_plru);
  assign p_way  = p_free != '0 ? onehot4_index(p_free & (~p_free + 1'b1)) : plru_victim(p_plru);
  assign u_old  = u_entry[u_way];
  assign p_old  = p_entry[p_way];

  // ---------------------------------------------- lines on their way here

  typedef struct packed {
    logic        valid;
    logic        wanted;  // the bus waits for it
    logic [30:6] line;
    way_t        way;
    logic [2:0]  first;
  } arriving_t;

  arriving_t [1:0] arriving_q;  // the older first
  arriving_t       asked;
  logic      [2:0] arrived_q;   // words of the older
  logic            failed_q, failed, last_arrives;
  logic      [2:0] arrives_word;
  logic      [1:0] u_same, u_first, u_taken, p_taken;
  logic            ahead_arriving;

  for (genvar i = 0; i < 2; i++) begin : g_arriving
    assign u_same[i]  = arriving_q[i].valid && arriving_q[i].line == u_line;
    assign u_first[i] = arriving_q[i].first == up_req_addr[5:3];
    assign u_taken[i] = arriving_q[i].valid && arriving_q[i].way == u_way
        && arriving_q[i].line[6+:SET_BITS] == u_set;
    assign p_taken[i] = arriving_q[i].valid && arriving_q[i].way == p_way
        && arriving_q[i].line[6+:SET_BITS] == p_set;
  end

  assign ahead_arriving = (arriving_q[0].valid && !arriving_q[0].wanted)
      || (arriving_q[1].valid && !arriving_q[1].wanted);
  assign arrives_word = arriving_q[0].first + arrived_q;
  assign last_arrives = mem_rvalid && arrived_q == '1;
  assign failed       = last_arrives && (failed_q || mem_rerr);

  // ------------------------------------------------- lines on their way out

  typedef enum logic [1:0] {
    EMPTY,
    COPY,   // from the RAM to the buffer, for a cycle more than there are words
    WRITE
  } out_state_t;

  out_state_t  out_state_q;
  logic [30:6] out_line_q;
  way_t        out_way_q;
  logic [2:0]  out_word_q, out_read_word_q;
  logic [2:0]  out_count_q;
  logic        out_reading_q, out_read_q;
  logic [63:0] out_data_q[LINE_WORDS];

  // ------------------------------------------------------------ decisions

  // A line that was read and is being passed to the bus, or one that the bus writes.
  logic        sending_q, writing_q;
  way_t        up_way_q;
  set_t        up_set_q;
  logic [2:0]  up_word_q, up_count_q;

  logic u_able, u_replace, u_join, u_read_hit, u_read_miss, u_write;
  logic p_able, p_replace, p_read;
  logic u_reads, advance;
  logic ahead_q;  // `p_line_q` is to be read

  // To take a way from a line, which must be neither on its way nor needed.
  assign u_replace = u_taken == '0 && (!(u_old.valid && u_old.dirty) || out_state_q == EMPTY);
  assign p_replace = p_taken == '0 && !writing_q
      && !(sending_q && up_way_q == p_way && up_set_q == p_set)
      && (!(p_old.valid && p_old.dirty) || (out_state_q == EMPTY && !sending_q));

  assign u_able = up_req_valid && u_fresh && !init_q && !failed;

  // One that is being read ahead will do if it comes in the right order, and none of it
  // has passed.
  assign u_join = u_able && !up_req_we
      && ((u_same[0] && u_first[0] && arrived_q == '0 && !mem_rvalid) || (u_same[1] && u_first[1]));
  assign u_read_hit  = u_able && !up_req_we && u_hit && u_same == '0 && !out_reading_q;
  assign u_read_miss = u_able && !up_req_we && !u_hit && !arriving_q[1].valid && u_replace
      && !(out_state_q != EMPTY && out_line_q == u_line);
  assign u_write     = u_able && up_req_we && (u_hit ? u_same == '0 : u_replace);

  assign p_able = ahead_q && p_fresh && !init_q && !failed && !up_req_valid;
  assign p_read = p_able && !p_hit && !arriving_q[1].valid && !ahead_arriving && p_replace
      && !(out_state_q != EMPTY && out_line_q == p_line_q);

  assign mem_req_valid = u_read_miss || p_read;
  assign mem_req_addr  = u_read_miss ? up_req_addr : {p_line_q, 3'b0};
  assign up_req_ready  = u_join || u_read_hit || (u_read_miss && mem_req_ready) || u_write;

  // Whether to go on reading ahead, from the line now asked for.
  assign u_reads = up_req_ready && !up_req_we;
  assign advance = u_reads && (u_read_miss || u_old.ahead) && u_line[11:6] != '1;

  logic asks, replaces;
  assign asks     = mem_req_valid && mem_req_ready;
  assign replaces = (u_read_miss && mem_req_ready && u_old.valid && u_old.dirty)
      || (u_write && !u_hit && u_old.valid && u_old.dirty)
      || (p_read && mem_req_ready && p_old.valid && p_old.dirty);

  assign asked = '{
      valid: 1'b1,
      wanted: u_read_miss,
      line: mem_req_addr[30:6],
      way: u_read_miss ? u_way : p_way,
      first: mem_req_addr[5:3]
  };

  logic        touch;
  set_t        touch_set;
  way_t        touch_way;
  assign touch     = init_q || up_req_ready || (p_read && mem_req_ready);
  assign touch_set = init_q ? init_set_q : up_req_valid ? u_set : p_set;
  assign touch_way = up_req_valid ? u_way : p_way;

  always_ff @(posedge clk)
    if (touch) plru_q[touch_set] <= init_q ? '0 : plru_touch(up_req_valid ? u_plru : p_plru, touch_way);

  always_comb begin
    tag_set = up_req_valid ? u_set : p_set;
    tag_way = up_req_valid ? u_way : p_way;
    tag_new = '{
        valid: 1'b1,
        dirty: up_req_valid && up_req_we,  // one that was read ahead is not modified yet
        ahead: !up_req_valid,
        tag: up_req_valid ? u_line[30:TAG_LOW] : p_line_q[30:TAG_LOW]
    };
    // Most hits change nothing, and are not to delay the next lookup.
    tag_we = (up_req_ready && (up_req_we || !u_hit || u_old.ahead)) || (p_read && mem_req_ready);
    if (init_q || failed) begin
      tag_we  = 1'b1;
      tag_set = init_q ? init_set_q : arriving_q[0].line[6+:SET_BITS];
      tag_way = arriving_q[0].way;
      tag_new = '0;
    end
  end

  // ------------------------------------------------------------- the data

  // One port reads, for the bus or to get a line out. The other writes what comes from
  // memory, which does not wait, or from the bus. Reading a word in the cycle in which
  // it is written gives the old one. So a line can leave just ahead of its successor.
  logic [SET_BITS+4:0] raddr, waddr;
  logic                data_we;
  logic         [63:0] rdata_q, wdata;

  always_comb begin
    if (out_reading_q) raddr = {out_way_q, out_line_q[6+:SET_BITS], out_word_q};
    else if (sending_q) raddr = {up_way_q, up_set_q, up_word_q};
    else raddr = {u_way, u_set, up_req_addr[5:3]};
  end

  assign up_wready = writing_q && !mem_rvalid;
  assign data_we   = mem_rvalid || (up_wvalid && up_wready);
  assign waddr     = mem_rvalid
      ? {arriving_q[0].way, arriving_q[0].line[6+:SET_BITS], arrives_word}
      : {up_way_q, up_set_q, up_word_q};
  assign wdata     = mem_rvalid ? mem_rdata : up_wdata;

  block_ram #(
      .DEPTH(SETS * WAYS * LINE_WORDS)
  ) data (
      .clk,
      .raddr,
      .rdata(rdata_q),
      .we(data_we),
      .waddr,
      .wdata
  );

  logic       send_q;
  logic       passes;
  assign passes    = mem_rvalid && arriving_q[0].wanted;
  assign up_rvalid = send_q || passes;
  assign up_rdata  = send_q ? rdata_q : mem_rdata;
  assign up_rerr   = !send_q && mem_rerr;

  assign mem_wvalid = out_state_q == WRITE;
  assign mem_wline  = out_line_q;
  assign mem_wdata  = out_data_q[out_count_q];

  assign quiet = !arriving_q[0].valid && out_state_q == EMPTY && !writing_q && !init_q;

  // -------------------------------------------------------------- control

  always_ff @(posedge clk) begin
    // The bus.
    if (up_req_ready) begin
      up_way_q   <= u_way;
      up_set_q   <= u_set;
      up_word_q  <= up_req_addr[5:3] + 3'(u_read_hit);
      up_count_q <= 3'(u_read_hit);
      sending_q  <= u_read_hit;
      writing_q  <= u_write;
    end else if (sending_q || (up_wvalid && up_wready)) begin
      up_word_q  <= up_word_q + 3'd1;
      up_count_q <= up_count_q + 3'd1;
      if (up_count_q == '1) begin
        sending_q <= 1'b0;
        writing_q <= 1'b0;
      end
    end
    send_q <= u_read_hit || sending_q;

    // From memory.
    if (mem_rvalid) begin
      arrived_q <= arrived_q + 3'd1;
      failed_q  <= !last_arrives && (failed_q || mem_rerr);
    end
    if (last_arrives) begin
      arriving_q[0]       <= arriving_q[1];
      arriving_q[1].valid <= 1'b0;
      if (u_join) arriving_q[0].wanted <= 1'b1;  // the newer
    end else if (u_join) begin
      if (u_same[0]) arriving_q[0].wanted <= 1'b1;
      else arriving_q[1].wanted <= 1'b1;
    end
    // There is room: `arriving_q[1]` was free.
    if (asks) arriving_q[arriving_q[0].valid && !last_arrives] <= asked;

    // To memory.
    out_read_q      <= out_reading_q;
    out_read_word_q <= out_word_q;
    if (out_read_q) out_data_q[out_read_word_q] <= rdata_q;
    if (out_reading_q) begin
      out_word_q  <= out_word_q + 3'd1;
      out_count_q <= out_count_q + 3'd1;
      if (out_count_q == '1) out_reading_q <= 1'b0;
    end
    if (out_state_q == COPY && !out_reading_q) out_state_q <= WRITE;
    if (mem_wvalid && mem_wready) begin
      out_count_q <= out_count_q + 3'd1;
      if (out_count_q == '1) out_state_q <= EMPTY;
    end
    if (replaces) begin
      out_state_q   <= COPY;
      out_reading_q <= 1'b1;
      out_line_q    <= up_req_valid ? {u_old.tag, u_set} : {p_old.tag, p_set};
      out_way_q     <= up_req_valid ? u_way : p_way;
      // In the order in which the new line comes.
      out_word_q    <= up_req_valid && !up_req_we ? up_req_addr[5:3] : '0;
      out_count_q   <= '0;
    end

    // Ahead.
    if (advance) begin
      ahead_q  <= 1'b1;
      p_line_q <= u_line + 1'b1;
    end else if (p_able && (p_hit || (p_read && mem_req_ready))) ahead_q <= 1'b0;

    init_set_q <= init_set_q + 1'b1;
    if (init_set_q == '1) init_q <= 1'b0;

    if (rst) begin
      init_q        <= 1'b1;
      init_set_q    <= '0;
      sending_q     <= 1'b0;
      send_q        <= 1'b0;
      writing_q     <= 1'b0;
      arriving_q    <= '0;
      arrived_q     <= '0;
      failed_q      <= 1'b0;
      out_state_q   <= EMPTY;
      out_reading_q <= 1'b0;
      ahead_q       <= 1'b0;
    end
  end
endmodule
