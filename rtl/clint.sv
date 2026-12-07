// The CLINT, in the SiFive layout the interpreter's (src/clint.h) follows and
// OpenSBI's ACLINT drivers expect: msip at 0x0, mtimecmp at 0x4000, mtime at
// 0xbff8, one hart. A request is taken whenever it is valid and answered in
// the next cycle; the rest of the 64 KiB window reads zero and ignores
// writes, as SiFive's does.
//
// mtime moves by one in each cycle `tick` is high. What drives tick is the
// platform's choice: the board divides its clock down to the device tree's
// timebase-frequency, and the testbench pulses it every two steps, as the
// interpreter's CLINT counts, so that time stands still between a step's
// interrupt decision and its retirement and the commit hands Spike the time
// the core decided on. For that, `mtime` shows the tick in the same cycle it
// is high (from a register holding mtime + 1), not a cycle later: the
// testbench raises tick right after the edge that retires a step, and the
// next step may decide in the very next cycle.
//
// Accesses are served by byte lanes within one doubleword: any width the
// core sends (1, 2, 4 or 8 bytes) lands as it would in the interpreter's
// byte-wise model, except that the bytes of a misaligned access past the end
// of its doubleword are dropped (read as zero, not written). No software
// touches the CLINT that way.
module clint (
    input  logic        clk,
    input  logic        rst,
    input  logic        tick,

    input  logic        req_valid,
    input  logic [15:0] req_addr,
    input  logic [3:0]  req_size,
    input  logic        req_we,
    input  logic [63:0] req_wdata,
    output logic        rsp_valid,
    output logic [63:0] rsp_rdata,

    output logic [63:0] mtime,
    output logic        irq_mti,
    output logic        irq_msi
);
    logic [63:0] time_q, time_inc, mtimecmp;
    logic        msip;

    assign mtime = tick ? time_inc : time_q;

    wire  [2:0]  lane  = req_addr[2:0];
    wire  [12:0] dword = req_addr[15:3];
    wire  [15:0] size_bytes = (16'd1 << req_size) - 16'd1;
    wire  [7:0]  bmask = 8'(size_bytes << lane);
    logic [63:0] wmask, wshift;
    always_comb
        for (int i = 0; i < 8; i++) wmask[8*i +: 8] = {8{bmask[i]}};
    assign wshift = req_wdata << {lane, 3'b000};

    localparam logic [12:0] DW_MSIP = 13'(16'h0000 >> 3);
    localparam logic [12:0] DW_CMP  = 13'(16'h4000 >> 3);
    localparam logic [12:0] DW_TIME = 13'(16'hbff8 >> 3);

    wire wr = req_valid && req_we;
    wire [63:0] time_wr = (mtime & ~wmask) | (wshift & wmask);

    always_ff @(posedge clk) begin
        if (rst) begin
            time_q   <= '0;
            time_inc <= 64'd1;
            // mtimecmp has no reset value in the spec; zero is the
            // interpreter's choice, and mie.MTIE resets to zero anyway.
            mtimecmp <= '0;
            msip     <= 1'b0;
        end else begin
            if (wr && dword == DW_TIME) begin
                time_q   <= time_wr;
                time_inc <= time_wr + 64'd1;
            end else if (tick) begin
                time_q   <= time_inc;
                time_inc <= time_inc + 64'd1;
            end
            if (wr && dword == DW_CMP) mtimecmp <= (mtimecmp & ~wmask) | (wshift & wmask);
            if (wr && dword == DW_MSIP && bmask[0]) msip <= wshift[0];
        end
    end

    // A cycle behind mtime and mtimecmp: the lines may move at any cycle, since
    // the core reports the lines each step sampled.
    always_ff @(posedge clk) begin
        irq_mti <= !rst && time_q >= mtimecmp;
        irq_msi <= !rst && msip;
    end

    always_ff @(posedge clk) begin
        logic [63:0] r;
        rsp_valid <= req_valid && !rst;
        r = dword == DW_MSIP ? {63'd0, msip} : dword == DW_CMP ? mtimecmp
          : dword == DW_TIME ? mtime : 64'd0;
        rsp_rdata <= (r & wmask) >> {lane, 3'b000};
    end
endmodule
