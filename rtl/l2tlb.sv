// A second-level TLB for the walker (ptw.sv): what both TLBs lost, but only 4 KiB pages,
// as there are few of the others. It is direct-mapped, in block RAM, and answers a
// cycle after it is asked.
//
// SFENCE.VMA for one address removes that page for every address space. For more than one,
// all entries go, one in each cycle, and until then there are no hits.
module l2tlb
  import riscv_pkg::*;
#(
    parameter int ENTRIES = 512
) (
    input logic clk,
    input logic rst,

    input  logic [38:12] vpn,
    input  logic [15:0]  asid,
    output logic         found,   // for the page asked for in the last cycle
    output leaf_t        leaf,
    output logic         g,

    input logic       fill,
    input tlb_entry_t fill_entry,

    input logic         fence,
    input logic         fence_by_va,
    /* verilator lint_off UNUSEDSIGNAL */  // whatever is there goes
    input logic [38:12] fence_va
    /* verilator lint_on UNUSEDSIGNAL */
);
  localparam int INDEX_BITS = $clog2(ENTRIES);
  localparam int TAG_BITS = 27 - INDEX_BITS;

  typedef struct packed {
    logic                valid;
    logic                g;
    logic [15:0]         asid;
    logic [TAG_BITS-1:0] tag;
    logic [43:0]         ppn;
    permissions_t        may;
    logic                mtag;
    logic                io;
  } entry_t;

  entry_t                read, written;
  logic                  clearing_q, we;
  logic [INDEX_BITS-1:0] clear_q, waddr;
  logic [TAG_BITS-1:0]   tag_q;

  block_ram #(
      .WIDTH($bits(entry_t)),
      .DEPTH(ENTRIES)
  ) ram (
      .clk,
      .raddr(vpn[12+:INDEX_BITS]),
      .rdata(read),
      .we,
      .waddr,
      .wdata(written)
  );

  assign found = !clearing_q && read.valid && read.tag == tag_q
      && (read.g || read.asid == asid);
  assign g     = read.g;
  assign leaf  = '{level: 2'd0, ppn: read.ppn, may: read.may, mtag: read.mtag, io: read.io};

  always_comb begin
    written = '{
        valid: 1'b1,
        g: fill_entry.g,
        asid: fill_entry.asid,
        tag: fill_entry.vpn[26-:TAG_BITS],
        ppn: fill_entry.leaf.ppn,
        may: fill_entry.leaf.may,
        mtag: fill_entry.leaf.mtag,
        io: fill_entry.leaf.io
    };
    waddr = fill_entry.vpn[INDEX_BITS-1:0];
    we    = fill && fill_entry.leaf.level == 2'd0;
    if (clearing_q || fence) begin
      written.valid = 1'b0;
      waddr         = clearing_q ? clear_q : fence_va[12+:INDEX_BITS];
      we            = 1'b1;
    end
  end

  always_ff @(posedge clk) begin
    tag_q <= vpn[38-:TAG_BITS];
    // Clearing goes on over a fence for one address, as it will come to that too, or
    // has been there, with nothing written since.
    if (rst || (fence && !fence_by_va)) begin
      clearing_q <= 1'b1;
      clear_q    <= '0;
    end else if (clearing_q) begin
      clear_q <= clear_q + 1'b1;
      if (clear_q == '1) clearing_q <= 1'b0;
    end
  end
endmodule
