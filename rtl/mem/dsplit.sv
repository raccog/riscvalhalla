// Splits a data access that crosses a doubleword into the two pieces either
// side of the boundary, for memory that serves a doubleword at a time (the
// cache's lines are doublewords in block RAM). The core already splits at
// pages (a piece can be 1 to 8 bytes at any alignment); this splits again,
// in order, and joins the two answers right-aligned, err if either erred.
// Like the core's own split, a store's two pieces are separate writes. The
// core keeps one data access in flight; so does this.
module dsplit (
    input  logic        clk,
    input  logic        rst,

    input  logic        up_req_valid,
    output logic        up_req_ready,
    input  logic [63:0] up_req_addr,
    input  logic [3:0]  up_req_size,
    input  logic        up_req_we,
    input  logic [63:0] up_req_wdata,
    output logic        up_rsp_valid,
    output logic [63:0] up_rsp_rdata,
    output logic        up_rsp_err,

    output logic        dn_req_valid,
    input  logic        dn_req_ready,
    output logic [63:0] dn_req_addr,
    output logic [3:0]  dn_req_size,
    output logic        dn_req_we,
    output logic [63:0] dn_req_wdata,
    input  logic        dn_rsp_valid,
    input  logic [63:0] dn_rsp_rdata,
    input  logic        dn_rsp_err
);
    wire [4:0] end_byte = {2'b00, up_req_addr[2:0]} + {1'b0, up_req_size};
    wire crossing = end_byte > 5'd8;
    wire [3:0] lo_len = 4'd8 - {1'b0, up_req_addr[2:0]};

    // IDLE passes a request that fits straight through; a crossing one is
    // taken here and sent as LO then HI.
    typedef enum logic [2:0] {IDLE, PASS, LO, LO_WAIT, HI, HI_WAIT} state_t;
    state_t      state;
    logic [63:0] addr, wdata, lo_data;
    logic [3:0]  size, len0;
    logic        we, lo_err;

    always_comb begin
        dn_req_valid = 1'b0;
        dn_req_addr  = up_req_addr;
        dn_req_size  = up_req_size;
        dn_req_we    = up_req_we;
        dn_req_wdata = up_req_wdata;
        up_req_ready = 1'b0;
        case (state)
            IDLE: begin
                dn_req_valid = up_req_valid && !crossing;
                up_req_ready = crossing ? 1'b1 : dn_req_ready;
            end
            LO: begin
                dn_req_valid = 1'b1;
                dn_req_addr  = addr;
                dn_req_size  = len0;
                dn_req_we    = we;
                dn_req_wdata = wdata;
            end
            HI: begin
                dn_req_valid = 1'b1;
                dn_req_addr  = {addr[63:3] + 61'd1, 3'b000};
                dn_req_size  = size - len0;
                dn_req_we    = we;
                dn_req_wdata = wdata >> {len0, 3'b000};
            end
            default: ;
        endcase
    end

    always_comb begin
        up_rsp_valid = 1'b0;
        up_rsp_rdata = dn_rsp_rdata;
        up_rsp_err   = dn_rsp_err;
        if (state == PASS) up_rsp_valid = dn_rsp_valid;
        if (state == HI_WAIT) begin
            up_rsp_valid = dn_rsp_valid;
            up_rsp_rdata = lo_data | (dn_rsp_rdata << {len0, 3'b000});
            up_rsp_err   = lo_err || dn_rsp_err;
        end
    end

    always_ff @(posedge clk) begin
        if (rst) state <= IDLE;
        else case (state)
            IDLE: if (up_req_valid && up_req_ready) begin
                state <= crossing ? LO : PASS;
                addr  <= up_req_addr;
                size  <= up_req_size;
                we    <= up_req_we;
                wdata <= up_req_wdata;
                len0  <= lo_len;
            end
            PASS: if (dn_rsp_valid) state <= IDLE;
            LO: if (dn_req_ready) state <= LO_WAIT;
            LO_WAIT: if (dn_rsp_valid) begin
                lo_data <= dn_rsp_rdata;
                lo_err  <= dn_rsp_err;
                state   <= HI;
            end
            HI: if (dn_req_ready) state <= HI_WAIT;
            HI_WAIT: if (dn_rsp_valid) state <= IDLE;
            default: state <= IDLE;
        endcase
    end
endmodule
