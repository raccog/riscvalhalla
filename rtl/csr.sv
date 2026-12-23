// CSRs, trap entry and return, and the choice of which interrupt to take.
module csr
  import riscv_pkg::*;
(
    input logic clk,
    input logic rst,

    // Device interrupt lines and mtime, as sampled for this instruction.
    input logic        irq_msi,
    input logic        irq_mti,
    input logic        irq_mei,
    input logic [63:0] mtime,

    // One Zicsr access. `illegal` is valid whenever `valid` is; the write
    // happens only with `commit`.
    input  logic        valid,
    input  logic        commit,
    input  logic [11:0] addr,
    input  logic [1:0]  op,        // funct3[1:0]: 01 write, 10 set, 11 clear
    input  logic        writes,    // CSRRS and CSRRC with rs1=x0 do not write
    input  logic [63:0] operand,
    output logic [63:0] rdata,
    output logic        illegal,

    input  logic        trap,
    input  logic        trap_irq,
    input  logic [5:0]  trap_cause,
    input  logic [63:0] trap_tval,
    input  logic [63:0] trap_pc,
    input  logic        mret,
    input  logic        retire,
    output logic [63:0] trap_vector,
    output logic [63:0] epc,

    output priv_t      privilege,
    output logic       irq_valid,  // an interrupt must be taken now
    output logic [5:0] irq_cause,
    output logic       irq_wake    // WFI may finish
);
  localparam logic [63:0] MISA = {2'd2, 36'b0, 26'((1 << 0) | (1 << 2) | (1 << 8) | (1 << 12) | (1 << 20))};
  localparam logic [63:0] MIE_MASK = (1 << IRQ_MSI) | (1 << IRQ_MTI) | (1 << IRQ_MEI);
  // cycle, time and instret; the other hpmcounters do not exist.
  localparam logic [63:0] COUNTER_MASK = 64'h7;
  localparam logic [63:0] INHIBIT_MASK = 64'h5;

  priv_t       priv_q;
  logic        mie_q, mpie_q, mprv_q, tw_q;
  logic [1:0]  mpp_q;
  logic [63:0] mie_reg_q, mtvec_q, mscratch_q, mepc_q, mcause_q, mtval_q;
  logic [63:0] mcounteren_q, mcountinhibit_q;
  logic        menvcfg_fiom_q;
  logic [63:0] mcycle_q, minstret_q;

  assign privilege = priv_q;

  // ------------------------------------------------------------ read side

  logic [63:0] mstatus, mip, menvcfg;

  always_comb begin
    mstatus = '0;
    mstatus[3] = mie_q;
    mstatus[7] = mpie_q;
    mstatus[12:11] = mpp_q;
    mstatus[17] = mprv_q;
    mstatus[21] = tw_q;
    mstatus[33:32] = 2'd2;  // UXL
  end

  always_comb begin
    mip = '0;
    mip[IRQ_MSI] = irq_msi;
    mip[IRQ_MTI] = irq_mti;
    mip[IRQ_MEI] = irq_mei;
  end

  assign menvcfg = {63'b0, menvcfg_fiom_q};

  logic exists;

  always_comb begin
    exists = 1'b1;
    rdata  = '0;
    unique case (addr) inside
      CSR_CYCLE, CSR_MCYCLE:     rdata = mcycle_q;
      CSR_TIME:                  rdata = mtime;
      CSR_INSTRET, CSR_MINSTRET: rdata = minstret_q;
      CSR_MVENDORID, CSR_MIMPID, CSR_MHARTID, CSR_MCONFIGPTR: rdata = '0;
      CSR_MARCHID:               rdata = 64'd1;
      CSR_MSTATUS:               rdata = mstatus;
      CSR_MISA:                  rdata = MISA;
      CSR_MIE:                   rdata = mie_reg_q;
      CSR_MTVEC:                 rdata = mtvec_q;
      CSR_MCOUNTEREN:            rdata = mcounteren_q;
      CSR_MENVCFG:               rdata = menvcfg;
      CSR_MCOUNTINHIBIT:         rdata = mcountinhibit_q;
      CSR_MSCRATCH:              rdata = mscratch_q;
      CSR_MEPC:                  rdata = mepc_q;
      CSR_MCAUSE:                rdata = mcause_q;
      CSR_MTVAL:                 rdata = mtval_q;
      CSR_MIP:                   rdata = mip;
      // Machine counters 3 to 31 and their event selectors are mandatory but
      // may be hardwired to zero.
      [12'hb03 : 12'hb1f], [12'h323 : 12'h33f]: rdata = '0;
      default:                   exists = 1'b0;
    endcase
  end

  logic counter_denied;
  assign counter_denied = addr inside {CSR_CYCLE, CSR_TIME, CSR_INSTRET}
      && priv_q != PRIV_M && !mcounteren_q[addr[5:0]];

  assign illegal = valid && (!exists
      || priv_q < priv_t'(addr[9:8])
      || (writes && addr[11:10] == 2'b11)
      || counter_denied);

  // ----------------------------------------------------------- write side

  logic we;
  logic [63:0] wdata;
  assign we = commit && writes && !illegal;

  always_comb begin
    unique case (op)
      2'b10:   wdata = rdata | operand;
      2'b11:   wdata = rdata & ~operand;
      default: wdata = operand;
    endcase
  end

  // A reserved tvec mode leaves the old mode in place.
  function automatic logic [63:0] legal_tvec(logic [1:0] old_mode, logic [63:0] next);
    return {next[63:2], next[1] ? old_mode : next[1:0]};
  endfunction

  // The write to mcountinhibit already governs the instruction that makes it.
  logic inhibit_cycle, inhibit_instret;
  assign {inhibit_instret, inhibit_cycle} = we && addr == CSR_MCOUNTINHIBIT
      ? {wdata[2], wdata[0]} : {mcountinhibit_q[2], mcountinhibit_q[0]};

  always_ff @(posedge clk) begin
    if (rst) begin
      priv_q          <= PRIV_M;
      mie_q           <= 1'b0;
      mpie_q          <= 1'b0;
      mpp_q           <= PRIV_U;
      mprv_q          <= 1'b0;
      tw_q            <= 1'b0;
      mie_reg_q       <= '0;
      mtvec_q         <= '0;
      mscratch_q      <= '0;
      mepc_q          <= '0;
      mcause_q        <= '0;
      mtval_q         <= '0;
      mcounteren_q    <= '0;
      mcountinhibit_q <= '0;
      menvcfg_fiom_q  <= 1'b0;
      mcycle_q        <= '0;
      minstret_q      <= '0;
    end else begin
      if (!inhibit_cycle) mcycle_q <= mcycle_q + 64'd1;
      if (retire && !inhibit_instret) minstret_q <= minstret_q + 64'd1;

      // Later assignments win, so a write to a counter replaces its increment.
      if (we)
        unique case (addr)
          CSR_MSTATUS: begin
            mie_q  <= wdata[3];
            mpie_q <= wdata[7];
            if (wdata[12:11] inside {PRIV_U, PRIV_M}) mpp_q <= wdata[12:11];
            mprv_q <= wdata[17];
            tw_q   <= wdata[21];
          end
          CSR_MIE:           mie_reg_q <= wdata & MIE_MASK;
          CSR_MTVEC:         mtvec_q <= legal_tvec(mtvec_q[1:0], wdata);
          CSR_MCOUNTEREN:    mcounteren_q <= wdata & COUNTER_MASK;
          CSR_MENVCFG:       menvcfg_fiom_q <= wdata[0];
          CSR_MCOUNTINHIBIT: mcountinhibit_q <= wdata & INHIBIT_MASK;
          CSR_MSCRATCH:      mscratch_q <= wdata;
          CSR_MEPC:          mepc_q <= {wdata[63:1], 1'b0};
          CSR_MCAUSE:        mcause_q <= wdata;
          CSR_MTVAL:         mtval_q <= wdata;
          CSR_MCYCLE:        mcycle_q <= wdata;
          CSR_MINSTRET:      minstret_q <= wdata;
          default: ;
        endcase

      if (trap) begin
        mepc_q   <= trap_pc;
        mcause_q <= {trap_irq, 57'b0, trap_cause};
        mtval_q  <= trap_tval;
        mpp_q    <= priv_q;
        mpie_q   <= mie_q;
        mie_q    <= 1'b0;
        priv_q   <= PRIV_M;
      end

      if (mret) begin
        priv_q <= priv_t'(mpp_q);
        mie_q  <= mpie_q;
        mpie_q <= 1'b1;
        mpp_q  <= PRIV_U;
        if (mpp_q != PRIV_M) mprv_q <= 1'b0;
      end
    end
  end

  assign epc = mepc_q;
  assign trap_vector = {mtvec_q[63:2], 2'b00}
      + (trap_irq && mtvec_q[0] ? {56'b0, trap_cause, 2'b00} : '0);

  // ---------------------------------------------------------- interrupts

  logic [63:0] pending;
  assign pending  = mip & mie_reg_q;
  assign irq_wake = pending != '0;

  always_comb begin
    irq_valid = irq_wake && (priv_q != PRIV_M || mie_q);
    if (pending[IRQ_MEI]) irq_cause = 6'(IRQ_MEI);
    else if (pending[IRQ_MSI]) irq_cause = 6'(IRQ_MSI);
    else irq_cause = 6'(IRQ_MTI);
  end
endmodule
