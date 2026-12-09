// The board's memory behind the SoC (rtl/soc.sv): what its imem_* and
// dmem_* buses reach once the devices have taken theirs.
//
//   0x0000_1000  the boot ROM, 4 KiB of block RAM loaded from ROM_HEX
//                (rtl/fpga/bootrom.S); read-only, a store to it gets err
//   0x8000_0000  RAM, 2^AW bytes, through rtl/mem/cache.sv to the memory
//                port m_* (a doubleword per request: the DRAM controller's
//                user port, through rtl/fpga/dram_bridge.sv on the board,
//                the testbench's memory in simulation)
//   elsewhere    err: an access fault, as the testbench's bus gives
//
// Data accesses that cross a doubleword are split first (rtl/mem/dsplit.sv).
// Each bus keeps its responses in request order: the ROM and err answer in
// the next cycle and the cache when it can, so a request for one waits
// while the other has any outstanding.
module memsys #(
    parameter int    AW = 27,
    parameter string ROM_HEX = "bootrom.hex"
) (
    input  logic        clk,
    input  logic        rst,

    input  logic        imem_req_valid,
    output logic        imem_req_ready,
    input  logic [63:0] imem_req_addr,
    output logic        imem_rsp_valid,
    output logic [31:0] imem_rsp_rdata,
    output logic        imem_rsp_err,

    input  logic        dmem_req_valid,
    output logic        dmem_req_ready,
    input  logic [63:0] dmem_req_addr,
    input  logic [3:0]  dmem_req_size,
    input  logic        dmem_req_we,
    input  logic [63:0] dmem_req_wdata,
    output logic        dmem_rsp_valid,
    output logic [63:0] dmem_rsp_rdata,
    output logic        dmem_rsp_err,

    output logic          m_req_valid,
    input  logic          m_req_ready,
    output logic          m_req_we,
    output logic [AW-4:0] m_req_addr,
    output logic [63:0]   m_req_wdata,
    output logic [7:0]    m_req_mask,
    input  logic          m_rsp_valid,
    input  logic [63:0]   m_rsp_rdata
);
    localparam logic [63:0] RAM_BASE = 64'h8000_0000;
    localparam int          ROM_WORDS = 512;

    // The data bus, a doubleword at a time.
    logic        d_valid, d_ready, d_we, d_rsp_valid, d_rsp_err;
    logic [63:0] d_addr, d_wdata, d_rsp_rdata;
    logic [3:0]  d_size;
    dsplit u_split (
        .clk, .rst,
        .up_req_valid(dmem_req_valid), .up_req_ready(dmem_req_ready), .up_req_addr(dmem_req_addr),
        .up_req_size(dmem_req_size), .up_req_we(dmem_req_we), .up_req_wdata(dmem_req_wdata),
        .up_rsp_valid(dmem_rsp_valid), .up_rsp_rdata(dmem_rsp_rdata), .up_rsp_err(dmem_rsp_err),
        .dn_req_valid(d_valid), .dn_req_ready(d_ready), .dn_req_addr(d_addr), .dn_req_size(d_size),
        .dn_req_we(d_we), .dn_req_wdata(d_wdata),
        .dn_rsp_valid(d_rsp_valid), .dn_rsp_rdata(d_rsp_rdata), .dn_rsp_err(d_rsp_err)
    );

    function automatic logic in_ram(input logic [63:AW] a);
        return a == RAM_BASE[63:AW];
    endfunction
    function automatic logic in_rom(input logic [63:12] a);
        return a == 52'd1;                      // 0x1000-0x1fff
    endfunction

    // The cache and its two ports.
    logic        ci_valid, ci_ready, ci_rsp_valid, cd_valid, cd_ready, cd_rsp_valid;
    logic [31:0] ci_rsp_rdata;
    logic [63:0] cd_rsp_rdata;
    cache #(.AW(AW)) u_cache (
        .clk, .rst,
        .i_req_valid(ci_valid), .i_req_ready(ci_ready), .i_req_addr(imem_req_addr[AW-1:0]),
        .i_rsp_valid(ci_rsp_valid), .i_rsp_rdata(ci_rsp_rdata),
        .d_req_valid(cd_valid), .d_req_ready(cd_ready), .d_req_addr(d_addr[AW-1:0]),
        .d_req_size(d_size), .d_req_we(d_we), .d_req_wdata(d_wdata),
        .d_rsp_valid(cd_rsp_valid), .d_rsp_rdata(cd_rsp_rdata),
        .m_req_valid, .m_req_ready, .m_req_we, .m_req_addr, .m_req_wdata, .m_req_mask,
        .m_rsp_valid, .m_rsp_rdata
    );

    // The ROM: one read port per bus.
    logic [63:0] rom [ROM_WORDS];
    initial $readmemh(ROM_HEX, rom);
    logic [63:0] rom_i, rom_d;

    // Instruction bus.
    logic [2:0] i_cpend;    // requests the cache has not answered
    logic       i_fix;      // a ROM or err answer due next cycle
    logic       i_fix_err, i_fix_hi;
    wire i_ram = in_ram(imem_req_addr[63:AW]);
    assign ci_valid       = imem_req_valid && i_ram && !i_fix;
    wire   i_fix_take     = imem_req_valid && !i_ram && i_cpend == 0;
    assign imem_req_ready = i_ram ? ci_ready && !i_fix : i_cpend == 0;
    always_ff @(posedge clk) begin
        rom_i <= rom[imem_req_addr[11:3]];
        i_fix_err <= !in_rom(imem_req_addr[63:12]);
        i_fix_hi  <= imem_req_addr[2];
        if (rst) begin
            i_cpend <= '0;
            i_fix   <= 1'b0;
        end else begin
            i_cpend <= i_cpend + 3'(ci_valid && ci_ready) - 3'(ci_rsp_valid);
            i_fix   <= i_fix_take;
        end
    end
    assign imem_rsp_valid = ci_rsp_valid || i_fix;
    assign imem_rsp_rdata = i_fix ? (i_fix_hi ? rom_i[63:32] : rom_i[31:0]) : ci_rsp_rdata;
    assign imem_rsp_err   = i_fix && i_fix_err;

    // Data bus (one access at a time, from dsplit).
    logic       d_cpend, d_fix, d_fix_err;
    logic [2:0] d_fix_lane;
    logic [3:0] d_fix_size;
    wire d_ram = in_ram(d_addr[63:AW]);
    assign cd_valid  = d_valid && d_ram && !d_fix;
    wire   d_fix_take = d_valid && !d_ram && !d_cpend;
    assign d_ready   = d_ram ? cd_ready && !d_fix : !d_cpend;
    always_ff @(posedge clk) begin
        rom_d <= rom[d_addr[11:3]];
        d_fix_err  <= !in_rom(d_addr[63:12]) || d_we;
        d_fix_lane <= d_addr[2:0];
        d_fix_size <= d_size;
        if (rst) begin
            d_cpend <= 1'b0;
            d_fix   <= 1'b0;
        end else begin
            if (cd_valid && cd_ready) d_cpend <= 1'b1;
            else if (cd_rsp_valid) d_cpend <= 1'b0;
            d_fix <= d_fix_take;
        end
    end
    logic [63:0] d_fix_mask;
    always_comb
        for (int b = 0; b < 8; b++)
            d_fix_mask[8*b +: 8] = (d_fix_size > 4'(b)) ? 8'hff : 8'h00;
    assign d_rsp_valid = cd_rsp_valid || d_fix;
    assign d_rsp_rdata = d_fix ? (rom_d >> {d_fix_lane, 3'b000}) & d_fix_mask : cd_rsp_rdata;
    assign d_rsp_err   = d_fix && d_fix_err;
endmodule
