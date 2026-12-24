// The debug module of the RISC-V debug specification 1.0, for all cores. It halts and
// resumes them, and has a halted one run short programs, which is how a debugger gets at
// its registers and at memory.
//
// A program is at most one instruction that this module makes, to move a register to or
// from `data0` and `data1`, and then the debugger's program buffer. The core fetches it,
// and reads and writes the data, over the bus like any device's: this is one at the last
// 2 KiB of the address space, which loads and stores reach from x0. It answers only while a
// program runs, and is an access fault for everyone else. Seen from there, it repeats every
// eight doublewords:
//
//   0 to 3   the program buffer, 8 words
//   4        two EBREAKs, which end it
//   6        data0 and data1
//   7        the instruction made here. A program starts with this and goes on at 8, or 0
//
// Of what is optional there are halt groups, one of them, for a core that hits a breakpoint
// to stop the others at once; selecting several harts; and halting on reset. Memory cannot
// be read while the cores run.
//
// The cores' reset does not reset this, so that a debugger can see them through it.
// `dmactive` does.
module debug_module #(
    parameter int HARTS = 1
) (
    input logic clk,

    // From debug_transport.sv.
    input  logic        dmi_req,
    input  logic        dmi_we,
    input  logic [6:0]  dmi_addr,
    input  logic [31:0] dmi_wdata,
    output logic [31:0] dmi_rdata,

    // The cores; see core.sv.
    input  logic                  harts_rst,
    output logic [HARTS-1:0]      halt,
    output logic [HARTS-1:0][2:0] halt_cause,
    output logic [HARTS-1:0]      go,
    output logic [HARTS-1:0]      resume,
    input  logic [HARTS-1:0]      halted,      // in debug mode
    input  logic [HARTS-1:0]      idle,        // and running no program
    input  logic [HARTS-1:0]      exception,   // the last program ended in one
    output logic                  ndmreset,    // reset everything but this

    // The device, with the port of those in peripherals.sv.
    input  logic        req,
    input  logic        we,
    input  logic [5:3]  addr,
    input  logic [7:0]  be,
    input  logic [63:0] wdata,
    output logic [63:0] rdata,
    output logic        err
);
  localparam logic [6:0]
      DATA0 = 7'h04, DATA1 = 7'h05, DMCONTROL = 7'h10, DMSTATUS = 7'h11, HAWINDOW = 7'h15,
      ABSTRACTCS = 7'h16, COMMAND = 7'h17, ABSTRACTAUTO = 7'h18, DMCS2 = 7'h32, HALTSUM0 = 7'h40;
  localparam logic [31:0] EBREAK = 32'h0010_0073, NOP = 32'h0000_0013;
  localparam logic [2:0] BY_REQUEST = 3'd3, BY_RESET = 3'd5, BY_GROUP = 3'd6;
  localparam logic [2:0]
      ERR_BUSY = 3'd1, ERR_UNSUPPORTED = 3'd2, ERR_EXCEPTION = 3'd3, ERR_STATE = 3'd4, ERR_OTHER = 3'd7;

  // There is no reset for these, only what an FPGA starts with.
  /* verilator lint_off PROCASSINIT */
  logic             active_q = 1'b0;
  logic [HARTS-1:0] have_reset_q = '1;
  /* verilator lint_on PROCASSINIT */

  logic write;
  assign write = dmi_req && dmi_we;

  // --------------------------------------------------------------- harts

  logic             hasel_q, ndmreset_q;
  logic [1:0]       hartsel_q, hartsel;
  logic             hasel;
  logic [HARTS-1:0] window_q, one, one_q, selected, selected_q;
  logic [HARTS-1:0] halt_request_q, resume_ack_q, reset_halt_q, reset_pending_q, group_q, group_pending_q;
  logic [HARTS-1:0] halted_before_q;
  logic             nonexistent, control;

  // What dmcontrol does, it does to the harts that the same write selects.
  assign control     = write && dmi_addr == DMCONTROL;
  assign hartsel     = dmi_wdata[17:16] | {2{dmi_wdata[25:18] != '0 || dmi_wdata[15:6] != '0}};
  assign hasel       = dmi_wdata[26];
  assign one         = HARTS'(4'd1 << hartsel);
  assign one_q       = HARTS'(4'd1 << hartsel_q);
  assign selected    = one | (hasel ? window_q : '0);
  assign selected_q  = one_q | (hasel_q ? window_q : '0);
  assign nonexistent = one_q == '0;
  assign ndmreset    = ndmreset_q && active_q;

  for (genvar h = 0; h < HARTS; h++) begin : g_hart
    always_ff @(posedge clk) begin
      halt[h]       <= active_q && (halt_request_q[h] || reset_pending_q[h] || group_pending_q[h]);
      halt_cause[h] <= halt_request_q[h] ? BY_REQUEST : reset_pending_q[h] ? BY_RESET : BY_GROUP;
      resume[h]     <= control && dmi_wdata[30] && !dmi_wdata[31] && selected[h];
    end
  end

  always_ff @(posedge clk) begin
    halted_before_q <= halted;
    if (harts_rst) have_reset_q <= '1;
    else if (control && dmi_wdata[28]) have_reset_q <= have_reset_q & ~selected;

    for (int h = 0; h < HARTS; h++) begin
      if (resume[h]) resume_ack_q[h] <= 1'b1;
      if (harts_rst) reset_pending_q[h] <= reset_halt_q[h];
      else if (halted[h]) reset_pending_q[h] <= 1'b0;
      // Only when one halts: afterwards each can be resumed by itself.
      if (halted[h] || harts_rst) group_pending_q[h] <= 1'b0;
      else if (group_q[h] && (group_q & halted & ~halted_before_q) != '0) group_pending_q[h] <= 1'b1;

      if (control && selected[h]) begin
        halt_request_q[h] <= dmi_wdata[31];
        if (dmi_wdata[30] && !dmi_wdata[31]) resume_ack_q[h] <= 1'b0;
        if (dmi_wdata[3]) reset_halt_q[h] <= 1'b1;
        else if (dmi_wdata[2]) reset_halt_q[h] <= 1'b0;
      end
      if (write && dmi_addr == DMCS2 && selected_q[h] && dmi_wdata[11] == 1'b0
          && dmi_wdata[6:3] == '0 && dmi_wdata[1:0] == 2'b10) group_q[h] <= dmi_wdata[2];
    end
    if (control) begin
      active_q   <= dmi_wdata[0];
      ndmreset_q <= dmi_wdata[1];
      hartsel_q  <= hartsel;
      hasel_q    <= hasel;
    end
    if (write && dmi_addr == HAWINDOW) window_q <= dmi_wdata[HARTS-1:0];

    if (!active_q) begin
      {halt_request_q, resume_ack_q, reset_halt_q, reset_pending_q, group_q, group_pending_q} <= '0;
      {ndmreset_q, hasel_q, hartsel_q, window_q} <= '0;
    end
  end

  // ------------------------------------------------------------ commands

  typedef enum logic [1:0] {
    IDLE,
    CHECK,
    START,
    RUN
  } state_t;

  state_t      state_q;
  logic        busy, at_data, at_program, touches, repeats, auto_run;
  logic [2:0]  error_q;
  logic [1:0]  auto_data_q;
  logic [7:0]  auto_program_q;
  // The command.
  logic        legal_q, double_q, postexec_q, transfer_q, to_register_q;
  logic [5:0]  register_q;  // 32 and up are the floating-point ones

  assign busy       = state_q != IDLE;
  assign at_data    = dmi_addr inside {DATA0, DATA1};
  assign at_program = dmi_addr[6:3] == 4'b0100;
  assign touches    = dmi_req && (at_data || at_program);
  assign repeats    = at_data ? auto_data_q[dmi_addr[0]] : auto_program_q[dmi_addr[2:0]];
  assign auto_run   = touches && repeats && !busy && error_q == '0;

  always_ff @(posedge clk) begin
    go <= '0;

    unique case (state_q)
      IDLE: if (auto_run || (write && dmi_addr == COMMAND && error_q == '0)) state_q <= CHECK;
      CHECK: begin
        state_q <= IDLE;
        if (!legal_q) error_q <= ERR_UNSUPPORTED;
        else if ((one_q & idle) == '0) error_q <= ERR_STATE;
        else begin
          go      <= one_q;
          state_q <= START;
        end
      end
      START: state_q <= RUN;  // the core sees `go`
      RUN:
      if (harts_rst) begin
        state_q <= IDLE;
        error_q <= ERR_OTHER;
      end else if ((one_q & idle) != '0) begin
        state_q <= IDLE;
        if ((one_q & exception) != '0) error_q <= ERR_EXCEPTION;
      end
    endcase

    if (busy) begin
      if (error_q == '0 && (touches || (write && dmi_addr inside {COMMAND, ABSTRACTCS, ABSTRACTAUTO})))
        error_q <= ERR_BUSY;
    end else if (write)
      unique case (dmi_addr)
        COMMAND:
        if (error_q == '0) begin
          // To or from a register, in 32 or 64 bits. x and f registers are the only ones;
          // a debugger gets at CSRs with a program.
          legal_q <= dmi_wdata[31:24] == '0 && !dmi_wdata[19]
              && (!dmi_wdata[17] || (dmi_wdata[22:21] == 2'b01 && dmi_wdata[15:6] == 10'h040));
          double_q      <= dmi_wdata[20];
          postexec_q    <= dmi_wdata[18];
          transfer_q    <= dmi_wdata[17];
          to_register_q <= dmi_wdata[16];
          register_q    <= dmi_wdata[5:0];
        end
        ABSTRACTCS:   error_q <= error_q & ~dmi_wdata[10:8];
        ABSTRACTAUTO: {auto_program_q, auto_data_q} <= {dmi_wdata[23:16], dmi_wdata[1:0]};
        default: ;
      endcase

    if (!active_q) begin
      {error_q, auto_program_q, auto_data_q} <= '0;
      state_q <= IDLE;
    end
  end

  // ------------------------------------------------- program and data

  // Two words wide, for the core. It has this to itself while a program runs, and the
  // debugger at all other times.
  logic [2:0]  index;
  logic [1:0]  ram_we;
  logic [63:0] ram_wdata, ram_rdata;

  assign index     = busy ? addr : {at_data, dmi_addr[2:1]};
  assign ram_wdata = busy ? wdata : {2{dmi_wdata}};
  assign ram_we    = busy ? {2{req && we && addr == 3'd6}} & {be[4], be[0]}
      : {2{write && touches}} & {dmi_addr[0], !dmi_addr[0]};

  for (genvar i = 0; i < 2; i++) begin : g_word
    (* ram_style = "distributed" *) logic [31:0] ram[8];
    initial for (int j = 0; j < 8; j++) ram[j] = '0;
    always_ff @(posedge clk) if (ram_we[i]) ram[index] <= ram_wdata[32*i+:32];
    assign ram_rdata[32*i+:32] = ram[index];
  end

  // LD, LW, FLD or FLW, or a store, at -0x7d0(x0).
  logic [31:0] move;
  assign move = to_register_q
      ? {12'h830, 5'd0, 2'b01, double_q, register_q[4:0], 4'b0000, register_q[5], 2'b11}
      : {7'h41, register_q[4:0], 5'd0, 2'b01, double_q, 5'h10, 4'b0100, register_q[5], 2'b11};

  always_ff @(posedge clk) begin
    unique case (addr)
      3'd4:    rdata <= {EBREAK, EBREAK};
      3'd7:    rdata <= {postexec_q ? NOP : EBREAK, transfer_q ? move : NOP};
      default: rdata <= ram_rdata;
    endcase
    err <= !busy;
  end

  // ---------------------------------------------------------------- reads

  logic any_halted, all_halted, any_running, all_running;

  // While the cores are in reset they are neither.
  assign any_halted  = !harts_rst && (selected_q & halted) != '0;
  assign all_halted  = !harts_rst && !nonexistent && (selected_q & ~halted) == '0;
  assign any_running = !harts_rst && (selected_q & ~halted) != '0;
  assign all_running = !harts_rst && !nonexistent && (selected_q & halted) == '0;

  always_ff @(posedge clk)
    if (dmi_req) begin
      dmi_rdata <= '0;
      unique case (dmi_addr)
        DMCONTROL: dmi_rdata <= {5'b0, hasel_q, 8'b0, hartsel_q, 14'b0, ndmreset_q, active_q};
        DMSTATUS: begin
          dmi_rdata[22]    <= 1'b1;  // impebreak
          dmi_rdata[19]    <= !nonexistent && (selected_q & ~have_reset_q) == '0;
          dmi_rdata[18]    <= (selected_q & have_reset_q) != '0;
          dmi_rdata[17]    <= !nonexistent && (selected_q & ~resume_ack_q) == '0;
          dmi_rdata[16]    <= (selected_q & resume_ack_q) != '0;
          dmi_rdata[15]    <= nonexistent && selected_q == '0;
          dmi_rdata[14]    <= nonexistent;
          dmi_rdata[13]    <= harts_rst && !nonexistent;
          dmi_rdata[12]    <= harts_rst && selected_q != '0;
          dmi_rdata[11:8]  <= {all_running, any_running, all_halted, any_halted};
          dmi_rdata[7]     <= 1'b1;  // authenticated
          dmi_rdata[5]     <= 1'b1;  // hasresethaltreq
          dmi_rdata[3:0]   <= 4'd3;  // version 1.0
        end
        HAWINDOW:     dmi_rdata <= 32'(window_q);
        ABSTRACTCS:   dmi_rdata <= {3'b0, 5'd8, 11'b0, busy, 1'b0, error_q, 4'b0, 4'd2};
        ABSTRACTAUTO: dmi_rdata <= {8'b0, auto_program_q, 14'b0, auto_data_q};
        DMCS2:        dmi_rdata[2] <= (one_q & group_q) != '0;
        HALTSUM0:     dmi_rdata <= 32'(halted);
        default:      if (touches) dmi_rdata <= ram_rdata[{dmi_addr[0], 5'b0}+:32];
      endcase
    end

  logic unused;
  assign unused = &{1'b0, be[7:5], be[3:1], dmi_wdata[29], dmi_wdata[27]};
endmodule
