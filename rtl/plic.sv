// The PLIC, in the SiFive layout ("riscv,plic0") of the interpreter's
// (src/plic.h): a priority word per source from 0x0, the pending word at
// 0x1000, an enable word per context from 0x2000 (0x80 apart), and a
// threshold and claim/complete word per context from 0x200000 (0x1000
// apart). 31 sources with 3-bit priorities, two contexts: 0 is the hart's M
// mode (MEIP), 1 its S mode (SEIP). A request is taken whenever it is valid
// and answered in the next cycle.
//
// As in the interpreter, every source is level-triggered and its pending
// bit follows its line, except that a claimed source forwards nothing until
// its handler completes it. Only aligned 32-bit accesses reach a register;
// anything else gets err (an access fault), since a narrower read of
// claim/complete would claim as a side effect of touching a byte. Offsets
// that name nothing read zero and ignore writes.
module plic #(
    parameter int NSRC = 32     // source IDs 0..NSRC-1; 0 means none
) (
    input  logic            clk,
    input  logic            rst,
    input  logic [NSRC-1:0] src,    // bit n is source n's line; bit 0 unused

    input  logic            req_valid,
    input  logic [25:0]     req_addr,
    input  logic [3:0]      req_size,
    input  logic            req_we,
    input  logic [31:0]     req_wdata,
    output logic            rsp_valid,
    output logic [63:0]     rsp_rdata,
    output logic            rsp_err,

    output logic            irq_mei,
    output logic            irq_sei
);
    localparam int IDW = $clog2(NSRC);

    logic [2:0]      prio [NSRC];
    logic [NSRC-1:0] enable [2];
    logic [2:0]      threshold [2];
    logic [NSRC-1:0] claimed;
    wire  [NSRC-1:0] pending = src & ~claimed & ~NSRC'(1);

    // Each context's best candidate (highest priority above its threshold,
    // ties to the lowest ID), worked out every cycle and registered: the
    // claim a read returns and the output line are a cycle behind the
    // sources, which only moves when the lines may move anyway.
    logic [IDW-1:0] best_q [2];
    always_ff @(posedge clk) begin
        for (int c = 0; c < 2; c++) begin
            logic [IDW-1:0] best;
            logic [2:0]     bp;
            best = '0;
            bp   = threshold[c];
            for (int i = 1; i < NSRC; i++)
                if (pending[i] && enable[c][i] && prio[i] > bp) begin
                    best = IDW'(i);
                    bp   = prio[i];
                end
            best_q[c] <= rst ? '0 : best;
        end
    end
    // best_q lags a claim by two edges (the claim, then the candidate worked
    // out without it): hold the lines low until then, or the handler could
    // return into a request it has just claimed.
    logic claim_now, claim_d;
    always_ff @(posedge clk) begin
        claim_d <= claim_now;
        irq_mei <= !rst && best_q[0] != '0 && !claim_now && !claim_d;
        irq_sei <= !rst && best_q[1] != '0 && !claim_now && !claim_d;
    end

    wire ok = req_size == 4'd4 && req_addr[1:0] == 2'b00;
    wire in_prio = req_addr < 26'h1000;
    wire [IDW-1:0] prio_id = IDW'(req_addr[11:2]);
    wire prio_hit = in_prio && req_addr[11:2] < 10'(NSRC);
    wire in_en  = req_addr >= 26'h2000 && req_addr < 26'h200000;
    wire en_ctx = req_addr[7];
    wire in_ctx = req_addr >= 26'h200000;
    wire ctx_hit = in_ctx && req_addr[25:12] < 14'h202;
    wire ctx_id = req_addr[12];
    wire is_thr = req_addr[11:0] == 12'h000;
    wire is_clm = req_addr[11:0] == 12'h004;
    // enable words: 0x2000 + 0x80 * ctx, so addr[20:7] is 0x40 + ctx.
    wire en_word = in_en && req_addr[20:8] == 13'h20 && req_addr[6:0] == '0;

    wire do_claim = req_valid && ok && !req_we && ctx_hit && is_clm;
    assign claim_now = do_claim;
    wire [IDW-1:0] cmpl_id = IDW'(req_wdata);

    always_ff @(posedge clk) begin
        if (rst) begin
            for (int i = 0; i < NSRC; i++) prio[i] <= '0;
            enable[0]    <= '0;
            enable[1]    <= '0;
            threshold[0] <= '0;
            threshold[1] <= '0;
            claimed      <= '0;
        end else begin
            if (req_valid && ok && req_we) begin
                if (prio_hit && prio_id != '0) prio[prio_id] <= req_wdata[2:0];
                if (en_word) enable[en_ctx] <= req_wdata[NSRC-1:0] & ~NSRC'(1);
                if (ctx_hit && is_thr) threshold[ctx_id] <= req_wdata[2:0];
                // A completion naming a source this context does not have
                // enabled is ignored, as the PLIC spec requires.
                if (ctx_hit && is_clm && req_wdata < 32'(NSRC) && enable[ctx_id][cmpl_id])
                    claimed[cmpl_id] <= 1'b0;
            end
            if (do_claim && best_q[ctx_id] != '0) claimed[best_q[ctx_id]] <= 1'b1;
        end
    end

    always_ff @(posedge clk) begin
        logic [31:0] r;
        rsp_valid <= req_valid && !rst;
        rsp_err   <= !ok;
        r = '0;
        if (prio_hit) r = {29'd0, prio[prio_id]};
        else if (req_addr == 26'h1000) r = 32'(pending);
        else if (en_word) r = 32'(enable[en_ctx]);
        else if (ctx_hit && is_thr) r = {29'd0, threshold[ctx_id]};
        else if (ctx_hit && is_clm) r = 32'(best_q[ctx_id]);
        rsp_rdata <= {32'd0, r};
    end
endmodule
