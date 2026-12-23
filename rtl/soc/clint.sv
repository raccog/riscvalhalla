// The CLINT, laid out as SiFive's and src/clint.rs are: msip at 0x0, mtimecmp at
// 0x4000 and mtime at 0xbff8, for one hart. The rest of its 64 KiB reads zero and
// ignores writes. mtime counts the cycles in which `tick` is high.
module clint (
    input logic clk,
    input logic rst,
    input logic tick,

    // The port of a device; see peripherals.sv.
    input  logic        req,
    input  logic        we,
    input  logic [15:3] addr,
    input  logic [7:0]  be,
    input  logic [63:0] wdata,
    output logic [63:0] rdata,

    output logic [63:0] mtime,
    output logic        irq_msi,
    output logic        irq_mti
);
  localparam logic [15:3] MSIP     = 13'(16'h0000 >> 3);
  localparam logic [15:3] MTIMECMP = 13'(16'h4000 >> 3);
  localparam logic [15:3] MTIME    = 13'(16'hbff8 >> 3);

  logic [63:0] mtime_q, mtimecmp_q, mask;
  logic        msip_q, write;

  assign write = req && we;
  always_comb for (int i = 0; i < 8; i++) mask[8*i+:8] = {8{be[i]}};

  always_ff @(posedge clk) begin
    if (rst) begin
      mtime_q    <= '0;
      mtimecmp_q <= '1;  // no interrupt until software asks for one
      msip_q     <= 1'b0;
    end else begin
      if (write && addr == MTIME) mtime_q <= (mtime_q & ~mask) | (wdata & mask);
      else if (tick) mtime_q <= mtime_q + 64'd1;
      if (write && addr == MTIMECMP) mtimecmp_q <= (mtimecmp_q & ~mask) | (wdata & mask);
      if (write && addr == MSIP && be[0]) msip_q <= wdata[0];
    end

    case (addr)
      MSIP: rdata <= {63'd0, msip_q};
      MTIMECMP: rdata <= mtimecmp_q;
      MTIME: rdata <= mtime_q;
      default: rdata <= '0;
    endcase
  end

  // Not registered here, as the core does that: the lines have to show a write by
  // the time it is answered, or a handler could return into the interrupt it has
  // just dealt with.
  assign mtime   = mtime_q;
  assign irq_msi = msip_q;
  assign irq_mti = mtime_q >= mtimecmp_q;
endmodule
