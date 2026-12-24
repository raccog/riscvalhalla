// The debug transport module of the RISC-V debug specification 1.0: from JTAG to the
// registers of debug_module.sv, which are in the core's clock.
//
// The JTAG state machine is not here. An FPGA has one already, and lends two of its
// instructions to the design (BSCANE2, USER3 and USER4): one selects `dtmcs` and the other
// `dmi`. OpenOCD has to be told their numbers; see tools/openocd/. In simulation
// rtl/tb/jtag.h is that state machine.
module debug_transport (
    // From the state machine, as BSCANE2 has them: the states change as `tck` falls.
    input  logic tck,
    input  logic test_reset,
    input  logic sel_dtmcs,
    input  logic sel_dmi,
    input  logic capture,
    input  logic shift,
    input  logic update,
    input  logic tdi,
    output logic tdo,

    // One access. `req` lasts a cycle, and `rdata` is right from the next until the one
    // after another `req`.
    input  logic        clk,
    output logic        req,
    output logic        we,
    output logic [6:0]  addr,
    output logic [31:0] wdata,
    input  logic [31:0] rdata
);
  localparam logic [1:0] OP_NONE = 2'd0, OP_WRITE = 2'd2, BUSY = 2'd3;
  // Of `tck`, for an access to finish when that is as fast as the cable makes it, 30 MHz.
  localparam logic [2:0] IDLE_CYCLES = 3'd7;

  // There is no reset, only what an FPGA starts with.
  /* verilator lint_off PROCASSINIT */

  // An access is under way while the two of these differ, as each side sees them.
  logic asked_q = 1'b0, answered_q = 1'b0;
  (* ASYNC_REG = "TRUE" *) logic [1:0] asked_sync_q = '0, answered_sync_q = '0;

  // ----------------------------------------------------------------- tck

  logic [40:0] shift_q;     // addr, data, op; or in its lower bits dtmcs
  logic [40:1] request_q;   // stays as it is until it has been answered
  logic        overrun_q = 1'b0;  // an access was asked for too early, and those after it are not made
  logic        busy;
  logic [31:0] dtmcs;

  assign busy  = asked_q != answered_sync_q[1];
  assign dtmcs = {17'b0, IDLE_CYCLES, {2{overrun_q}}, 6'd7, 4'd1};
  assign tdo   = shift_q[0];

  always_ff @(posedge tck) begin
    answered_sync_q <= {answered_sync_q[0], answered_q};

    if (capture && sel_dtmcs) shift_q <= {9'b0, dtmcs};
    if (capture && sel_dmi) begin
      shift_q <= {request_q[40:34], rdata, busy || overrun_q ? BUSY : OP_NONE};
      if (busy) overrun_q <= 1'b1;
    end
    if (shift && (sel_dtmcs || sel_dmi)) begin
      shift_q <= {tdi, shift_q[40:1]};
      if (sel_dtmcs) shift_q[31] <= tdi;
    end
    if (update && sel_dmi && !overrun_q && !busy && shift_q[1:0] inside {2'd1, OP_WRITE}) begin
      request_q <= shift_q[40:1];
      asked_q   <= !asked_q;
    end
    // dmireset and dmihardreset. An access always ends, so there is none to give up.
    if (test_reset || (update && sel_dtmcs && shift_q[17:16] != '0)) overrun_q <= 1'b0;
  end

  // ----------------------------------------------------------------- clk

  logic asked_before_q = 1'b0;

  assign req   = asked_sync_q[1] != asked_before_q;
  assign we    = request_q[1];
  assign addr  = request_q[40:34];
  assign wdata = request_q[33:2];

  always_ff @(posedge clk) begin
    asked_sync_q   <= {asked_sync_q[0], asked_q};
    asked_before_q <= asked_sync_q[1];
    answered_q     <= asked_before_q;
  end
endmodule
