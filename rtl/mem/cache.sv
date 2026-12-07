// The board's RAM cache: one cache for fetches and data together, so a store
// is visible to the next fetch with nothing to flush (FENCE.I only flushes
// the pipeline; see rtl/core.sv). Direct-mapped, 32-byte lines, 32 KiB of
// block RAM, write-through with no allocation on a write miss: memory always
// holds every byte, so the lines need no write-back, no flush on reset, and
// the testbench's memory (which Spike resyncs from) is never stale.
//
// Requests are offsets into RAM. A data request must not cross a doubleword
// (rtl/mem/dsplit.sv splits those first); a fetch is an aligned word. Hits
// are pipelined: a request is taken in one cycle (the block RAMs read), its
// tag compared in the next, and its response registered in the one after,
// so back-to-back hits answer one a cycle, two cycles after each request. A
// read miss fills its line (four reads on the memory port, in order) and
// answers from the fill; a store waits for memory to acknowledge it, which
// also orders it before any later miss. Responses come back in request
// order across both ports, data before fetches when both ask at once.
//
// What was taken in the cycle a miss was found (s1, behind it) read the RAMs
// before the fill, so it reads them again once the fill is in.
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
    localparam int IW = 10;             // 1024 lines
    localparam int OW = 5;              // 32 bytes
    localparam int TW = AW - IW - OW;   // tag bits

    // The block RAMs: data a doubleword wide, port A reading for requests,
    // port B writing fills and store hits; tags with a valid bit. Never read
    // and written at one address in one cycle: requests are not taken while
    // a fill or store writes.
    logic [63:0]   data_ram [1 << (IW + 2)];
    logic [TW:0]   tag_ram  [1 << IW];
    logic [63:0]   data_q;
    logic [TW:0]   tag_q;
    logic [IW+1:0] rd_word;
    logic          wr_data_en, wr_tag_en;
    logic [IW+1:0] wr_word;
    logic [63:0]   wr_data;
    logic [7:0]    wr_be;
    logic [TW:0]   wr_tag;

    initial for (int i = 0; i < (1 << IW); i++) tag_ram[i] = '0;

    always_ff @(posedge clk) begin
        data_q <= data_ram[rd_word];
        tag_q  <= tag_ram[rd_word[IW+1:2]];
    end
    always_ff @(posedge clk) begin
        if (wr_data_en)
            for (int b = 0; b < 8; b++)
                if (wr_be[b]) data_ram[wr_word][8*b +: 8] <= wr_data[8*b +: 8];
        if (wr_tag_en) tag_ram[wr_word[IW+1:2]] <= wr_tag;
    end

    // s1: the request whose RAMs were read last cycle.
    logic          s1_valid, s1_d, s1_we, s1_stale;
    logic [AW-1:0] s1_addr;
    logic [3:0]    s1_size;
    logic [63:0]   s1_wdata;

    // s2: the miss or store being served.
    typedef enum logic [1:0] {S2_IDLE, S2_FILL, S2_STORE} s2_t;
    s2_t           s2;
    logic          s2_d, s2_sent;
    logic [AW-1:0] s2_addr;
    logic [3:0]    s2_size;
    logic [2:0]    fill_req, fill_rsp;
    logic [63:0]   fill_word;

    wire busy = s2 != S2_IDLE || (s1_valid && (s1_we || s1_stale));
    assign d_req_ready = !busy;
    assign i_req_ready = !busy && !d_req_valid;
    wire take_d = d_req_valid && !busy;
    wire take_i = i_req_valid && !busy && !d_req_valid;
    wire take   = take_d || take_i;
    wire replay = s1_valid && s1_stale && s2 == S2_IDLE;
    wire [AW-1:0] take_addr = take_d ? d_req_addr : i_req_addr;
    assign rd_word = replay ? s1_addr[IW+OW-1:3] : take_addr[IW+OW-1:3];

    wire eval  = s1_valid && !s1_stale && s2 == S2_IDLE;
    wire hit   = tag_q[TW] && tag_q[TW-1:0] == s1_addr[AW-1:IW+OW];
    wire [2:0] s1_lane = s1_addr[2:0];
    wire [7:0] s1_be   = 8'((16'd1 << s1_size) - 16'd1) << s1_lane;

    function automatic logic [63:0] align(input logic [63:0] w, input logic [2:0] lane,
                                          input logic [3:0] size);
        logic [63:0] m;
        m = size >= 4'd8 ? '1 : (64'd1 << {size, 3'b000}) - 64'd1;
        return (w >> {lane, 3'b000}) & m;
    endfunction

    // Store hits update the line as the store is sent; fills write each
    // doubleword as it arrives and the tag with the last.
    always_comb begin
        wr_data_en = 1'b0;
        wr_tag_en  = 1'b0;
        wr_word    = s1_addr[IW+OW-1:3];
        wr_data    = s1_wdata << {s1_lane, 3'b000};
        wr_be      = s1_be;
        wr_tag     = {1'b1, s2_addr[AW-1:IW+OW]};
        if (eval && s1_we && hit) wr_data_en = 1'b1;
        if (s2 == S2_FILL && m_rsp_valid) begin
            wr_data_en = 1'b1;
            wr_word    = {s2_addr[IW+OW-1:OW], fill_rsp[1:0]};
            wr_data    = m_rsp_rdata;
            wr_be      = '1;
            wr_tag_en  = fill_rsp == 3'd3;
        end
    end

    assign m_req_valid = (s2 == S2_FILL && fill_req != 3'd4) || (s2 == S2_STORE && !s2_sent);
    assign m_req_we    = s2 == S2_STORE;
    assign m_req_addr  = s2 == S2_STORE ? s2_addr[AW-1:3] : {s2_addr[AW-1:OW], fill_req[1:0]};
    assign m_req_wdata = s1_wdata << {s2_addr[2:0], 3'b000};
    assign m_req_mask  = 8'((16'd1 << s2_size) - 16'd1) << s2_addr[2:0];

    always_ff @(posedge clk) begin
        i_rsp_valid <= 1'b0;
        d_rsp_valid <= 1'b0;
        if (rst) begin
            s1_valid <= 1'b0;
            s1_stale <= 1'b0;
            s2       <= S2_IDLE;
        end else begin
            if (replay) s1_stale <= 1'b0;
            if (eval) begin
                if (s1_we) begin
                    s2      <= S2_STORE;
                    s2_sent <= 1'b0;
                end else if (hit) begin
                    i_rsp_valid <= !s1_d;
                    d_rsp_valid <= s1_d;
                    i_rsp_rdata <= s1_addr[2] ? data_q[63:32] : data_q[31:0];
                    d_rsp_rdata <= align(data_q, s1_lane, s1_size);
                end else begin
                    s2       <= S2_FILL;
                    fill_req <= '0;
                    fill_rsp <= '0;
                end
                s2_d    <= s1_d;
                s2_addr <= s1_addr;
                s2_size <= s1_size;
                // The store's data stays in s1_wdata: nothing is taken
                // behind a store.
                s1_valid <= 1'b0;
            end
            if (take) begin
                s1_valid <= 1'b1;
                s1_d     <= take_d;
                s1_we    <= take_d && d_req_we;
                s1_addr  <= take_addr;
                s1_size  <= take_d ? d_req_size : 4'd4;
                if (take_d) s1_wdata <= d_req_wdata;
                s1_stale <= eval && !s1_we && !hit;
            end

            case (s2)
                S2_FILL: begin
                    if (m_req_valid && m_req_ready) fill_req <= fill_req + 3'd1;
                    if (m_rsp_valid) begin
                        fill_rsp <= fill_rsp + 3'd1;
                        if (fill_rsp[1:0] == s2_addr[OW-1:3]) fill_word <= m_rsp_rdata;
                        if (fill_rsp == 3'd3) begin
                            s2 <= S2_IDLE;
                            i_rsp_valid <= !s2_d;
                            d_rsp_valid <= s2_d;
                            i_rsp_rdata <= s2_addr[2] ? m_rsp_rdata[63:32] : m_rsp_rdata[31:0];
                            d_rsp_rdata <= align(m_rsp_rdata, s2_addr[2:0], s2_size);
                            if (s2_addr[OW-1:3] != 2'd3) begin
                                i_rsp_rdata <= s2_addr[2] ? fill_word[63:32] : fill_word[31:0];
                                d_rsp_rdata <= align(fill_word, s2_addr[2:0], s2_size);
                            end
                        end
                    end
                end
                S2_STORE: begin
                    if (m_req_valid && m_req_ready) s2_sent <= 1'b1;
                    if (m_rsp_valid) begin
                        s2 <= S2_IDLE;
                        d_rsp_valid <= 1'b1;
                        d_rsp_rdata <= '0;
                    end
                end
                default: ;
            endcase
        end
    end
endmodule
