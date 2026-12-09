// The board's RAM cache: split 32 KiB 2-way set-associative instruction and
// data caches (512 sets x 2 ways x 32-byte lines), each fronted by a 512-byte
// (64-entry) direct-mapped LUTRAM L0 filter cache for 1-cycle registered hits.
//
// Write-through on D$ with posted write pipelining: stores update D$ (L1 on
// hit, L0 on hit or full 8-byte store), snoop I$ in hardware so code stores
// are visible to later fetches without a FENCE.I port, and push onto m_* as
// soon as m_req_ready accepts them (answering d_rsp_valid immediately rather
// than waiting for m_rsp_valid). Because tb.cpp commits a store to its memory
// on the m_req handshake, Spike cosim (including SC resync) always sees the
// latest data.
//
// Memory-port (m_*) contract for rtl/fpga/dram_bridge.sv: reads and writes are
// never in flight simultaneously (rd_inflight == 0 or wr_inflight == 0), and
// at most MAX_WR (6) writes or 4 fill reads are outstanding at once, keeping
// dram_bridge's 8-entry response FIFO from ever filling. Read misses fill
// critical-word-first and early-restart on beat 0 while the remaining three
// beats complete in the background; the other cache keeps serving hits
// throughout.
module cache #(
    parameter int AW = 27       // RAM offset bits: 128 MiB
) (
    input  logic          clk,
    input  logic          rst,

    input  logic          i_req_valid,
    output logic          i_req_ready,
    input  logic [AW-1:0] i_req_addr,
    output logic          i_rsp_valid,
    output logic [31:0]   i_rsp_rdata,

    input  logic          d_req_valid,
    output logic          d_req_ready,
    input  logic [AW-1:0] d_req_addr,
    input  logic [3:0]    d_req_size,
    input  logic          d_req_we,
    input  logic [63:0]   d_req_wdata,
    output logic          d_rsp_valid,
    output logic [63:0]   d_rsp_rdata,

    // Memory, a doubleword per request, one response per request (the read
    // data, or for a write an acknowledgement), in order.
    output logic          m_req_valid,
    input  logic          m_req_ready,
    output logic          m_req_we,
    output logic [AW-4:0] m_req_addr,
    output logic [63:0]   m_req_wdata,
    output logic [7:0]    m_req_mask,
    input  logic          m_rsp_valid,
    input  logic [63:0]   m_rsp_rdata
);
    localparam int IW     = 9;              // 512 sets per cache (2 ways = 32 KiB)
    localparam int OW     = 5;              // 32-byte lines (4 doublewords)
    localparam int TW     = AW - IW - OW;   // L1 tag bits (13 for AW=27)
    localparam int SETS   = 1 << IW;
    localparam int WORDS  = 1 << (IW + 2);
    localparam int L0W    = 6;              // 64-entry L0 doubleword filter cache (512 B)
    localparam int L0TW   = AW - L0W - 3;   // L0 tag bits (18 for AW=27)
    localparam int MAX_WR = 6;              // < dram_bridge's 8-entry response FIFO

    // Fetch addresses are word-aligned; low two bits are unused.
    wire _unused_i_lo = ^i_req_addr[1:0];

    // Carry-free byte enables and load alignment (avoids 64-bit subtractor chains).
    function automatic logic [7:0] size_be(input logic [3:0] size);
        logic [7:0] m;
        for (int b = 0; b < 8; b++) m[b] = (size > 4'(b));
        return m;
    endfunction

    function automatic logic [63:0] align(input logic [63:0] w, input logic [2:0] lane,
                                          input logic [3:0] size);
        logic [63:0] s, m;
        s = w >> {lane, 3'b000};
        for (int b = 0; b < 8; b++) m[8*b +: 8] = (size > 4'(b)) ? 8'hff : 8'h00;
        return s & m;
    endfunction

    // =========================================================================
    // Memory-port state (shared between I$ fills, D$ fills, and posted writes)
    // =========================================================================
    typedef enum logic [1:0] {M_IDLE, M_IFILL, M_DFILL} m_state_t;
    m_state_t    m_state;
    logic [3:0]  wr_inflight;
    logic [2:0]  fill_req, fill_rsp;

    // =========================================================================
    // L1 Instruction Cache (32 KiB, 2-way, 32-byte lines) + 512 B L0 LUTRAM
    // =========================================================================
    logic [63:0]     i_data0 [WORDS];
    logic [63:0]     i_data1 [WORDS];
    (* ram_style = "block" *) logic [TW:0] i_tag0 [SETS];    // {valid, tag}, as D$'s
    (* ram_style = "block" *) logic [TW:0] i_tag1 [SETS];
    (* ram_style = "distributed" *) logic i_lru [SETS];

    initial for (int i = 0; i < SETS; i++) begin
        i_tag0[i] = '0;
        i_tag1[i] = '0;
        i_lru[i]  = 1'b0;
    end

    logic [63:0]     i_data0_q, i_data1_q;
    logic [TW:0]     i_tag0_q,  i_tag1_q;
    logic [TW:0]     sn_tag0_q, sn_tag1_q;

    (* ram_style = "distributed" *) logic [63:0]     i_l0_data [1 << L0W];
    (* ram_style = "distributed" *) logic [L0TW-1:0] i_l0_tag  [1 << L0W];
    logic [(1 << L0W)-1:0] i_l0_val;

    // I$ pipeline state
    logic            i_s1_valid, i_s1_stale, i_s1_fmiss;
    logic [AW-1:2]   i_s1_addr;
    logic            i_miss_valid, i_miss_way;
    logic [AW-1:2]   i_miss_addr;

    // =========================================================================
    // L1 Data Cache (32 KiB, 2-way, 32-byte lines) + 512 B L0 LUTRAM
    // =========================================================================
    logic [63:0]     d_data0 [WORDS];
    logic [63:0]     d_data1 [WORDS];
    logic [TW:0]     d_tag0  [SETS];    // {valid, tag}
    logic [TW:0]     d_tag1  [SETS];
    (* ram_style = "distributed" *) logic d_lru [SETS];

    initial for (int i = 0; i < SETS; i++) begin
        d_tag0[i] = '0;
        d_tag1[i] = '0;
        d_lru[i]  = 1'b0;
    end

    logic [63:0]     d_data0_q, d_data1_q;
    logic [TW:0]     d_tag0_q,  d_tag1_q;

    (* ram_style = "distributed" *) logic [63:0]     d_l0_data [1 << L0W];
    (* ram_style = "distributed" *) logic [L0TW-1:0] d_l0_tag  [1 << L0W];
    logic [(1 << L0W)-1:0] d_l0_val;

    // D$ pipeline state
    logic            d_s1_valid, d_s1_we, d_st_dcache_done, d_st_sn_need, d_st_sn_done;
    logic [AW-1:0]   d_s1_addr;
    logic [3:0]      d_s1_size;
    logic [63:0]     d_s1_wdata;
    logic            d_miss_valid, d_miss_way;
    logic [AW-1:0]   d_miss_addr;
    logic [3:0]      d_miss_size;

    // =========================================================================
    // Handshakes and combinational lookups
    // =========================================================================
    // Both ready signals come strictly from flip-flops (no combinational loop
    // from request addresses or m_req_ready).
    // sn_inval: a store's snoop clears an I$ tag through port B this cycle;
    // port A neither takes nor replays then, so no lookup reads the block
    // RAM while it writes (only stores to code hit, so this costs nothing).
    logic sn_inval;
    wire i_busy = i_miss_valid || (i_s1_valid && i_s1_stale) || sn_inval;
    wire d_busy = d_s1_valid || d_miss_valid;
    assign i_req_ready = !i_busy;
    assign d_req_ready = !d_busy;

    wire i_take   = i_req_valid && i_req_ready;
    wire i_replay = i_s1_valid && i_s1_stale && !i_miss_valid && !sn_inval;
    wire d_take   = d_req_valid && d_req_ready;

    // Store snoop state: active from the cycle after a store is taken until its
    // I$ tag snoop completes.
    wire d_st_pend   = d_s1_valid && d_s1_we && !d_st_sn_done;
    wire sn_eval     = d_st_pend && !d_st_sn_need;
    wire [IW-1:0] d_s1_set = d_s1_addr[IW+OW-1:OW];
    wire [TW-1:0] d_s1_tag = d_s1_addr[AW-1:IW+OW];
    wire sn_hit0     = sn_tag0_q[TW] && (sn_tag0_q[TW-1:0] == d_s1_tag);
    wire sn_hit1     = sn_tag1_q[TW] && (sn_tag1_q[TW-1:0] == d_s1_tag);
    assign sn_inval  = sn_eval && (sn_hit0 || sn_hit1);

    // L0 I$ async read (1-cycle hit when I$ pipeline is empty and no concurrent
    // store targets the same L0 slot).
    wire [L0W-1:0]  i_l0_ridx = i_req_addr[L0W+2:3];
    wire [63:0]     i_l0_rd   = i_l0_data[i_l0_ridx];
    wire [L0TW-1:0] i_l0_rtag = i_l0_tag[i_l0_ridx];
    wire i_l0_sn_block = (d_take && d_req_we && (i_l0_ridx == d_req_addr[L0W+2:3]))
                      || (d_st_pend && (i_l0_ridx == d_s1_addr[L0W+2:3]));
    wire i_l0_hit = i_take && !i_s1_valid && !i_l0_sn_block
                 && i_l0_val[i_l0_ridx] && (i_l0_rtag == i_req_addr[AW-1:L0W+3]);

    // L1 I$ evaluation (stage 1)
    wire i_eval = i_s1_valid && !i_s1_stale && !i_miss_valid;
    wire [IW-1:0] i_s1_set = i_s1_addr[IW+OW-1:OW];
    wire [TW-1:0] i_s1_tag = i_s1_addr[AW-1:IW+OW];
    wire i_sn_match_s1 = d_st_pend && (i_s1_addr[AW-1:OW] == d_s1_addr[AW-1:OW]);
    wire i_sn_match_rq = d_st_pend && (i_req_addr[AW-1:OW] == d_s1_addr[AW-1:OW]);
    wire i_hit0 = i_tag0_q[TW] && (i_tag0_q[TW-1:0] == i_s1_tag);
    wire i_hit1 = i_tag1_q[TW] && (i_tag1_q[TW-1:0] == i_s1_tag);
    wire i_hit  = (i_hit0 || i_hit1) && !i_s1_fmiss && !i_sn_match_s1;
    wire [63:0] i_hit_data = i_hit0 ? i_data0_q : i_data1_q;

    // L0 D$ async read (1-cycle load hit; also read in stage 1 to merge partial
    // store hits into a full 64-bit LUTRAM write).
    wire [L0W-1:0]  d_l0_ridx = d_s1_valid ? d_s1_addr[L0W+2:3] : d_req_addr[L0W+2:3];
    wire [63:0]     d_l0_rd   = d_l0_data[d_l0_ridx];
    wire [L0TW-1:0] d_l0_rtag = d_l0_tag[d_l0_ridx];
    wire d_l0_hit = d_take && !d_req_we
                 && d_l0_val[d_l0_ridx] && (d_l0_rtag == d_req_addr[AW-1:L0W+3]);

    // L1 D$ evaluation (stage 1)
    wire d_load_eval = d_s1_valid && !d_s1_we;
    wire d_st_cache  = d_s1_valid && d_s1_we && !d_st_dcache_done;
    wire d_hit0 = d_tag0_q[TW] && (d_tag0_q[TW-1:0] == d_s1_tag);
    wire d_hit1 = d_tag1_q[TW] && (d_tag1_q[TW-1:0] == d_s1_tag);
    wire d_hit  = d_hit0 || d_hit1;
    wire [63:0] d_hit_data = d_hit0 ? d_data0_q : d_data1_q;

    wire [2:0]  d_s1_lane  = d_s1_addr[2:0];
    wire [7:0]  d_s1_be    = size_be(d_s1_size) << d_s1_lane;
    wire [63:0] d_s1_wsh   = d_s1_wdata << {d_s1_lane, 3'b000};
    wire        d_l0_hit_s1 = d_l0_val[d_l0_ridx] && (d_l0_rtag == d_s1_addr[AW-1:L0W+3]);
    logic [63:0] d_l0_merged;
    always_comb begin
        for (int b = 0; b < 8; b++)
            d_l0_merged[8*b +: 8] = d_s1_be[b] ? d_s1_wsh[8*b +: 8] : d_l0_rd[8*b +: 8];
    end

    // =========================================================================
    // Memory-port arbitration and fill addressing (critical-word-first)
    // =========================================================================
    wire d_st_active = d_s1_valid && d_s1_we;
    wire d_st_want_m = d_st_active && !d_st_sn_need;
    wire wr_can_send = (m_state == M_IDLE) && d_st_want_m && (wr_inflight < 4'(MAX_WR));
    wire wr_fire     = wr_can_send && m_req_ready;
    wire wr_ack      = (m_state == M_IDLE) && m_rsp_valid;

    wire start_dfill = (m_state == M_IDLE) && (wr_inflight == 4'd0) && !d_st_active && d_miss_valid;
    wire start_ifill = (m_state == M_IDLE) && (wr_inflight == 4'd0) && !d_st_active && !d_miss_valid && i_miss_valid;

    wire [1:0] ifill_req_w = i_miss_addr[OW-1:3] + fill_req[1:0];
    wire [1:0] dfill_req_w = d_miss_addr[OW-1:3] + fill_req[1:0];
    wire [1:0] ifill_rsp_w = i_miss_addr[OW-1:3] + fill_rsp[1:0];
    wire [1:0] dfill_rsp_w = d_miss_addr[OW-1:3] + fill_rsp[1:0];

    assign m_req_valid = (m_state != M_IDLE && fill_req != 3'd4) || wr_can_send;
    assign m_req_we    = wr_can_send;
    assign m_req_addr  = wr_can_send        ? d_s1_addr[AW-1:3] :
                         m_state == M_DFILL ? {d_miss_addr[AW-1:OW], dfill_req_w} :
                                              {i_miss_addr[AW-1:OW], ifill_req_w};
    assign m_req_wdata = d_s1_wsh;
    assign m_req_mask  = d_s1_be;

    // =========================================================================
    // L1 Block RAM read/write ports
    // =========================================================================
    wire [IW+1:0] i_rd_word = i_replay ? i_s1_addr[IW+OW-1:3] : i_req_addr[IW+OW-1:3];
    wire [IW-1:0] i_rd_set  = i_rd_word[IW+1:2];
    wire          i_fill_wr = (m_state == M_IFILL) && m_rsp_valid;
    wire          i_tag_we  = i_fill_wr && (fill_rsp == 3'd3);
    wire [IW+1:0] i_wr_word = {i_miss_addr[IW+OW-1:OW], ifill_rsp_w};
    wire [IW-1:0] i_wr_set  = i_miss_addr[IW+OW-1:OW];
    wire [IW-1:0] sn_rd_set = d_st_sn_need ? d_s1_addr[IW+OW-1:OW] : d_req_addr[IW+OW-1:OW];

    always_ff @(posedge clk) begin
        i_data0_q <= i_data0[i_rd_word];
        i_data1_q <= i_data1[i_rd_word];
        i_tag0_q  <= i_tag0[i_rd_set];
        i_tag1_q  <= i_tag1[i_rd_set];
    end
    always_ff @(posedge clk) begin
        if (i_fill_wr && !i_miss_way) i_data0[i_wr_word] <= m_rsp_rdata;
        if (i_fill_wr &&  i_miss_way) i_data1[i_wr_word] <= m_rsp_rdata;
    end
    // True dual-port Port B on I$ tags: writes on final fill beat, otherwise
    // reads for D-store snoops (a store waits for M_IDLE before snooping if
    // it arrived during M_IFILL, so reads and writes never conflict).
    // A snoop that hits clears the line's tag (its valid bit) through the
    // same port. One address and one value per port, so that Vivado keeps
    // the tags in block RAM.
    wire          ib0_we   = (i_tag_we && !i_miss_way) || (sn_eval && sn_hit0);
    wire          ib1_we   = (i_tag_we &&  i_miss_way) || (sn_eval && sn_hit1);
    wire [IW-1:0] ib0_addr = i_tag_we && !i_miss_way ? i_wr_set : ib0_we ? d_s1_set : sn_rd_set;
    wire [IW-1:0] ib1_addr = i_tag_we &&  i_miss_way ? i_wr_set : ib1_we ? d_s1_set : sn_rd_set;
    wire [TW:0]   ib_wdata = i_tag_we ? {1'b1, i_miss_addr[AW-1:IW+OW]} : '0;
    always_ff @(posedge clk) begin
        if (ib0_we) i_tag0[ib0_addr] <= ib_wdata;
        else        sn_tag0_q        <= i_tag0[ib0_addr];
    end
    always_ff @(posedge clk) begin
        if (ib1_we) i_tag1[ib1_addr] <= ib_wdata;
        else        sn_tag1_q        <= i_tag1[ib1_addr];
    end

    wire [IW+1:0] d_rd_word = d_req_addr[IW+OW-1:3];
    wire [IW-1:0] d_rd_set  = d_req_addr[IW+OW-1:OW];
    wire          d_fill_wr = (m_state == M_DFILL) && m_rsp_valid;
    wire          d_tag_we  = d_fill_wr && (fill_rsp == 3'd3);
    wire          d_wr0_en  = (d_fill_wr && !d_miss_way) || (d_st_cache && d_hit0);
    wire          d_wr1_en  = (d_fill_wr &&  d_miss_way) || (d_st_cache && d_hit1);
    wire [IW+1:0] d_wr_word = d_fill_wr ? {d_miss_addr[IW+OW-1:OW], dfill_rsp_w} : d_s1_addr[IW+OW-1:3];
    wire [63:0]   d_wr_data = d_fill_wr ? m_rsp_rdata : d_s1_wsh;
    wire [7:0]    d_wr_be   = d_fill_wr ? 8'hff : d_s1_be;
    wire [IW-1:0] d_wr_set  = d_miss_addr[IW+OW-1:OW];

    always_ff @(posedge clk) begin
        d_data0_q <= d_data0[d_rd_word];
        d_data1_q <= d_data1[d_rd_word];
        d_tag0_q  <= d_tag0[d_rd_set];
        d_tag1_q  <= d_tag1[d_rd_set];
    end
    always_ff @(posedge clk) begin
        if (d_wr0_en)
            for (int b = 0; b < 8; b++)
                if (d_wr_be[b]) d_data0[d_wr_word][8*b +: 8] <= d_wr_data[8*b +: 8];
        if (d_wr1_en)
            for (int b = 0; b < 8; b++)
                if (d_wr_be[b]) d_data1[d_wr_word][8*b +: 8] <= d_wr_data[8*b +: 8];
        if (d_tag_we && !d_miss_way) d_tag0[d_wr_set] <= {1'b1, d_miss_addr[AW-1:IW+OW]};
        if (d_tag_we &&  d_miss_way) d_tag1[d_wr_set] <= {1'b1, d_miss_addr[AW-1:IW+OW]};
    end

    // =========================================================================
    // L0 and LRU arrays: one write port each, in blocks of their own
    // =========================================================================
    // Each array is written from one place with no reset, so that Vivado
    // builds it as distributed RAM. Written from several branches of the
    // control block (with its reset), it was built from flip-flops and
    // multiplexers instead: some 37k LUTs, more than the FPGA has. The
    // writers of each are never active in one cycle: an evaluation in
    // stage 1 and a fill exclude each other (a fill runs only while its
    // cache's miss is outstanding, which keeps stage 1 empty), and a load
    // and a store in stage 1 are one or the other. The valid bits stay in
    // flip-flops, cleared on reset.
    logic            i_l0_we;
    logic [L0W-1:0]  i_l0_widx;
    logic [63:0]     i_l0_wdata;
    logic [L0TW-1:0] i_l0_wtag;
    always_comb begin
        i_l0_we    = 1'b0;
        i_l0_widx  = i_s1_addr[L0W+2:3];
        i_l0_wdata = i_hit_data;
        i_l0_wtag  = i_s1_addr[AW-1:L0W+3];
        if (i_eval && i_hit) i_l0_we = 1'b1;
        if (i_fill_wr) begin
            i_l0_we    = 1'b1;
            i_l0_widx  = {i_miss_addr[L0W+2:OW], ifill_rsp_w};
            i_l0_wdata = m_rsp_rdata;
            i_l0_wtag  = i_miss_addr[AW-1:L0W+3];
        end
    end
    always_ff @(posedge clk)
        if (i_l0_we) begin
            i_l0_data[i_l0_widx] <= i_l0_wdata;
            i_l0_tag[i_l0_widx]  <= i_l0_wtag;
        end

    logic            d_l0_we;
    logic [L0W-1:0]  d_l0_widx;
    logic [63:0]     d_l0_wdata;
    logic [L0TW-1:0] d_l0_wtag;
    always_comb begin
        d_l0_we    = 1'b0;
        d_l0_widx  = d_s1_addr[L0W+2:3];
        d_l0_wdata = d_l0_merged;
        d_l0_wtag  = d_s1_addr[AW-1:L0W+3];
        if (d_load_eval && d_hit) begin
            d_l0_we    = 1'b1;
            d_l0_wdata = d_hit_data;
        end
        if (d_st_cache && (d_l0_hit_s1 || d_s1_be == 8'hff)) d_l0_we = 1'b1;
        if (d_fill_wr) begin
            d_l0_we    = 1'b1;
            d_l0_widx  = {d_miss_addr[L0W+2:OW], dfill_rsp_w};
            d_l0_wdata = m_rsp_rdata;
            d_l0_wtag  = d_miss_addr[AW-1:L0W+3];
        end
    end
    always_ff @(posedge clk)
        if (d_l0_we) begin
            d_l0_data[d_l0_widx] <= d_l0_wdata;
            d_l0_tag[d_l0_widx]  <= d_l0_wtag;
        end

    // LRU: the way to replace next in a set, the one not used last.
    wire          i_lru_we   = (i_eval && i_hit) || (i_fill_wr && fill_rsp == 3'd3);
    wire [IW-1:0] i_lru_widx = i_fill_wr ? i_wr_set : i_s1_set;
    wire          i_lru_wval = i_fill_wr ? !i_miss_way : i_hit0;
    always_ff @(posedge clk) if (!rst && i_lru_we) i_lru[i_lru_widx] <= i_lru_wval;
    wire          d_lru_we   = (d_load_eval && d_hit) || (d_st_cache && d_hit)
                            || (d_fill_wr && fill_rsp == 3'd3);
    wire [IW-1:0] d_lru_widx = d_fill_wr ? d_wr_set : d_s1_set;
    wire          d_lru_wval = d_fill_wr ? !d_miss_way : d_hit0;
    always_ff @(posedge clk) if (!rst && d_lru_we) d_lru[d_lru_widx] <= d_lru_wval;

    // =========================================================================
    // Control, valid bits, and registered responses
    // =========================================================================
    always_ff @(posedge clk) begin
        i_rsp_valid <= 1'b0;
        d_rsp_valid <= 1'b0;

        if (rst) begin
            m_state          <= M_IDLE;
            wr_inflight      <= '0;
            fill_req         <= '0;
            fill_rsp         <= '0;
            i_l0_val         <= '0;
            i_s1_valid       <= 1'b0;
            i_s1_stale       <= 1'b0;
            i_s1_fmiss       <= 1'b0;
            i_miss_valid     <= 1'b0;
            d_l0_val         <= '0;
            d_s1_valid       <= 1'b0;
            d_s1_we          <= 1'b0;
            d_st_dcache_done <= 1'b0;
            d_st_sn_need     <= 1'b0;
            d_st_sn_done     <= 1'b0;
            d_miss_valid     <= 1'b0;
        end else begin
            // ---- Write-in-flight counter ------------------------------------
            if (m_state == M_IDLE)
                wr_inflight <= wr_inflight + 4'(wr_fire) - 4'(wr_ack);

            // ---- Instruction cache pipeline ---------------------------------
            if (i_replay) begin
                i_s1_stale <= 1'b0;
                i_s1_fmiss <= i_sn_match_s1;
            end

            if (i_eval) begin
                if (i_hit) begin
                    i_rsp_valid <= 1'b1;
                    i_rsp_rdata <= i_s1_addr[2] ? i_hit_data[63:32] : i_hit_data[31:0];
                    i_l0_val[i_s1_addr[L0W+2:3]]  <= 1'b1;
                end else begin
                    i_miss_valid <= 1'b1;
                    i_miss_addr  <= i_s1_addr;
                    i_miss_way   <= !i_tag0_q[TW] ? 1'b0 :
                                    !i_tag1_q[TW] ? 1'b1 : i_lru[i_s1_set];
                end
                i_s1_valid <= 1'b0;
            end

            if (i_take) begin
                if (i_l0_hit) begin
                    i_rsp_valid <= 1'b1;
                    i_rsp_rdata <= i_req_addr[2] ? i_l0_rd[63:32] : i_l0_rd[31:0];
                end else begin
                    i_s1_valid <= 1'b1;
                    i_s1_addr  <= i_req_addr[AW-1:2];
                    i_s1_stale <= i_eval && !i_hit;
                    i_s1_fmiss <= i_sn_match_rq;
                end
            end

            // ---- Data cache pipeline ----------------------------------------
            if (d_load_eval) begin
                if (d_hit) begin
                    d_rsp_valid <= 1'b1;
                    d_rsp_rdata <= align(d_hit_data, d_s1_lane, d_s1_size);
                    d_l0_val[d_s1_addr[L0W+2:3]]  <= 1'b1;
                end else begin
                    d_miss_valid <= 1'b1;
                    d_miss_addr  <= d_s1_addr;
                    d_miss_size  <= d_s1_size;
                    d_miss_way   <= !d_tag0_q[TW] ? 1'b0 :
                                    !d_tag1_q[TW] ? 1'b1 : d_lru[d_s1_set];
                end
                d_s1_valid <= 1'b0;
            end

            if (d_st_cache) begin
                d_st_dcache_done <= 1'b1;
                if (d_l0_hit_s1 || d_s1_be == 8'hff)
                    d_l0_val[d_s1_addr[L0W+2:3]]  <= 1'b1;
            end

            // Deferred I$ snoop read if store arrived during M_IFILL.
            if (d_s1_valid && d_s1_we && d_st_sn_need && (m_state == M_IDLE))
                d_st_sn_need <= 1'b0;

            // I$ store-snoop invalidation (takes priority over any concurrent
            // L0 I$ refill to the same slot).
            if (sn_eval) begin
                d_st_sn_done <= 1'b1;
                i_l0_val[d_s1_addr[L0W+2:3]] <= 1'b0;
            end

            // Posted write accepted by m_*: respond immediately.
            if (wr_fire) begin
                d_rsp_valid <= 1'b1;
                d_rsp_rdata <= '0;
                d_s1_valid  <= 1'b0;
            end

            if (d_take) begin
                if (d_l0_hit) begin
                    d_rsp_valid <= 1'b1;
                    d_rsp_rdata <= align(d_l0_rd, d_req_addr[2:0], d_req_size);
                end else begin
                    d_s1_valid       <= 1'b1;
                    d_s1_we          <= d_req_we;
                    d_s1_addr        <= d_req_addr;
                    d_s1_size        <= d_req_size;
                    d_s1_wdata       <= d_req_wdata;
                    d_st_dcache_done <= 1'b0;
                    d_st_sn_need     <= d_req_we && (m_state == M_IFILL || start_ifill);
                    d_st_sn_done     <= 1'b0;
                end
            end

            // ---- Memory fill FSM (critical-word-first + early restart) ------
            case (m_state)
                M_IDLE: begin
                    if (start_dfill) begin
                        m_state  <= M_DFILL;
                        fill_req <= '0;
                        fill_rsp <= '0;
                    end else if (start_ifill) begin
                        m_state  <= M_IFILL;
                        fill_req <= '0;
                        fill_rsp <= '0;
                    end
                end
                M_IFILL: begin
                    if (m_req_valid && m_req_ready) fill_req <= fill_req + 3'd1;
                    if (m_rsp_valid) begin
                        fill_rsp <= fill_rsp + 3'd1;
                        i_l0_val[{i_miss_addr[L0W+2:OW], ifill_rsp_w}]  <= 1'b1;
                        if (fill_rsp == 3'd0) begin
                            i_rsp_valid <= 1'b1;
                            i_rsp_rdata <= i_miss_addr[2] ? m_rsp_rdata[63:32] : m_rsp_rdata[31:0];
                        end
                        if (fill_rsp == 3'd3) begin
                            i_miss_valid    <= 1'b0;
                            m_state         <= M_IDLE;
                        end
                    end
                end
                M_DFILL: begin
                    if (m_req_valid && m_req_ready) fill_req <= fill_req + 3'd1;
                    if (m_rsp_valid) begin
                        fill_rsp <= fill_rsp + 3'd1;
                        d_l0_val[{d_miss_addr[L0W+2:OW], dfill_rsp_w}]  <= 1'b1;
                        if (fill_rsp == 3'd0) begin
                            d_rsp_valid <= 1'b1;
                            d_rsp_rdata <= align(m_rsp_rdata, d_miss_addr[2:0], d_miss_size);
                        end
                        if (fill_rsp == 3'd3) begin
                            d_miss_valid    <= 1'b0;
                            m_state         <= M_IDLE;
                        end
                    end
                end
                default: m_state <= M_IDLE;
            endcase
        end
    end
endmodule
