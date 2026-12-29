// What takes the place of every memory in the caches for the model checker. It keeps the one
// entry that the watched line and doubleword use, exactly. Any other entry reads as anything,
// anew in each cycle, so whatever is proved holds for all that could be there: the cores can
// do no more with real memories than with these.
//
// SET and WORD are defined by check.py. Memories are told apart by their size.
module \$mem_v2 (RD_CLK, RD_EN, RD_ARST, RD_SRST, RD_ADDR, RD_DATA, WR_CLK, WR_EN, WR_ADDR, WR_DATA);
  parameter MEMID = "";
  parameter signed SIZE = 4;
  parameter signed OFFSET = 0;
  parameter signed ABITS = 2;
  parameter signed WIDTH = 8;
  parameter INIT = 1'bx;
  parameter signed RD_PORTS = 1;
  parameter RD_CLK_ENABLE = 1'b0;
  parameter RD_CLK_POLARITY = 1'b1;
  parameter RD_TRANSPARENCY_MASK = 1'b0;
  parameter RD_COLLISION_X_MASK = 1'b0;
  parameter RD_WIDE_CONTINUATION = 1'b0;
  parameter RD_CE_OVER_SRST = 1'b0;
  parameter RD_ARST_VALUE = 1'b0;
  parameter RD_SRST_VALUE = 1'b0;
  parameter RD_INIT_VALUE = 1'b0;
  parameter signed WR_PORTS = 1;
  parameter WR_CLK_ENABLE = 1'b1;
  parameter WR_CLK_POLARITY = 1'b1;
  parameter WR_PRIORITY_MASK = 1'b0;
  parameter WR_WIDE_CONTINUATION = 1'b0;

  input [RD_PORTS-1:0] RD_CLK, RD_EN, RD_ARST, RD_SRST;
  input [RD_PORTS*ABITS-1:0] RD_ADDR;
  output [RD_PORTS*WIDTH-1:0] RD_DATA;
  input [WR_PORTS-1:0] WR_CLK;
  input [WR_PORTS*WIDTH-1:0] WR_EN, WR_DATA;
  input [WR_PORTS*ABITS-1:0] WR_ADDR;

  wire _TECHMAP_FAIL_ = RD_CLK_ENABLE != 0 || WR_CLK_ENABLE != {WR_PORTS{1'b1}}
      || WR_CLK_POLARITY != {WR_PORTS{1'b1}} || OFFSET != 0 || (SIZE != 512 && SIZE != 64 && SIZE != 8);

  localparam [ABITS-1:0] KEPT = SIZE == 512 ? `SET * 8 + `WORD : SIZE == 64 ? `SET : `WORD;

  reg [WIDTH-1:0] kept;
  wire [WIDTH*(WR_PORTS+1)-1:0] next;
  wire [RD_PORTS*WIDTH-1:0] anything;  // without a driver, so check.py makes it an input
  genvar i;
  assign next[WIDTH-1:0] = kept;
  always @(posedge WR_CLK[0]) kept <= next[WIDTH*WR_PORTS+:WIDTH];
  generate
    for (i = 0; i < WR_PORTS; i = i + 1) begin : g_write
      wire [WIDTH-1:0] enabled = WR_ADDR[i*ABITS+:ABITS] == KEPT ? WR_EN[i*WIDTH+:WIDTH] : {WIDTH{1'b0}};
      assign next[WIDTH*(i+1)+:WIDTH] =
          (next[WIDTH*i+:WIDTH] & ~enabled) | (WR_DATA[i*WIDTH+:WIDTH] & enabled);
    end
    for (i = 0; i < RD_PORTS; i = i + 1) begin : g_read
      assign RD_DATA[i*WIDTH+:WIDTH] =
          RD_ADDR[i*ABITS+:ABITS] == KEPT ? kept : anything[i*WIDTH+:WIDTH];
    end
  endgenerate
endmodule
