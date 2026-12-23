// The CLINT, laid out as SiFive's and src/clint.rs are: an msip for each hart from 0x0
// (4 bytes apart), an mtimecmp for each from 0x4000 (8 apart), and mtime at 0xbff8. The
// rest of its 64 KiB reads zero and ignores writes. mtime counts the cycles in which
// `tick` is high.
module clint #(
    parameter int HARTS = 1
) (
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
    output logic [HARTS-1:0] irq_msi,
    output logic [HARTS-1:0] irq_mti
);
  localparam logic [15:3] MSIP     = 13'(16'h0000 >> 3);
  localparam logic [15:3] MTIMECMP = 13'(16'h4000 >> 3);
  localparam logic [15:3] MTIME    = 13'(16'hbff8 >> 3);

  logic [63:0]      mtime_q, mask;
  logic [63:0]      mtimecmp_q[HARTS];
  logic [HARTS-1:0] msip_q;
  logic             write;

  assign write = req && we;
  always_comb for (int i = 0; i < 8; i++) mask[8*i+:8] = {8{be[i]}};

  always_ff @(posedge clk) begin
    if (rst) begin
      mtime_q <= '0;
      msip_q  <= '0;
      for (int h = 0; h < HARTS; h++) mtimecmp_q[h] <= '1;  // no interrupt until asked for
    end else begin
      if (write && addr == MTIME) mtime_q <= (mtime_q & ~mask) | (wdata & mask);
      else if (tick) mtime_q <= mtime_q + 64'd1;
      for (int h = 0; h < HARTS; h++) begin
        if (write && addr == MTIMECMP + 13'(h))
          mtimecmp_q[h] <= (mtimecmp_q[h] & ~mask) | (wdata & mask);
        // Two to a doubleword.
        if (write && addr == MSIP + 13'(h / 2) && be[4*(h%2)]) msip_q[h] <= wdata[32*(h%2)];
      end
    end

    rdata <= '0;
    if (addr == MTIME) rdata <= mtime_q;
    for (int h = 0; h < HARTS; h++) begin
      if (addr == MTIMECMP + 13'(h)) rdata <= mtimecmp_q[h];
      if (addr == MSIP + 13'(h / 2)) rdata[32*(h%2)] <= msip_q[h];
    end
  end

  // Not registered here, as the core does that: the lines have to show a write by
  // the time it is answered, or a handler could return into the interrupt it has
  // just dealt with.
  assign mtime   = mtime_q;
  assign irq_msi = msip_q;
  always_comb for (int h = 0; h < HARTS; h++) irq_mti[h] = mtime_q >= mtimecmp_q[h];
endmodule
