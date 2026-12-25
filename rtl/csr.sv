// CSRs, trap entry and return, and the choice of which interrupt to take.
//
// The CSRs that hold 64 bits for software and are needed one at a time are in a small RAM,
// `saved_q`: xtvec, xscratch, xepc, xcause, xtval and dpc. It has one port to write, so a trap
// takes three cycles to write its three, starting in the one with `trap`. Nothing can read them
// before that is over, since the first instruction of the handler has yet to be fetched. Of
// these only mcause has a value after reset. The RAM also has copies of stimecmp and tdata2, to
// read those from; what is compared with them all the time is in registers.
module csr
  import riscv_pkg::*;
#(
    parameter logic [63:0] HART_ID = 64'd0
) (
    input logic clk,
    input logic rst,
    input logic zimt,  // there are Zimt's CSRs and bits

    // Interrupt lines (lcofi, Sstc's sti, sei, mei, mti, msi): as they are now, to decide whether to
    // interrupt the next instruction, and as they were when that was decided for
    // the instruction that is reading a CSR or waiting.
    input logic [5:0]  irq_lines,
    input logic [5:0]  irq_lines_seen,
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
    input  logic        sret,
    input  logic        retire,

    // What an instruction that finished in the cycle before did to the floating-point
    // state: the flags it raises, and whether it wrote a register.
    input  logic [4:0]  fp_flags,
    input  logic        fp_written,
    output logic        fp_on,
    output logic [2:0]  frm,

    // Debug mode, which core.sv has the state of. Entering it saves `trap_pc`. For
    // `debug_launch` see there; it leaves debug mode if `debug_resume` is set.
    input  logic        debug_mode,
    input  logic        debug_enter,
    input  logic [2:0]  debug_cause,
    input  logic        debug_launch,
    input  logic        debug_resume,
    input  logic        irq_off,        // interrupt nothing
    output logic        debug_ebreak,   // EBREAK enters it from this mode
    output logic        debug_step,
    output trigger_t [TRIGGERS-1:0] triggers,

    output logic [63:0] target,     // where `trap`, `debug_launch`, MRET or SRET goes

    output priv_t      privilege,
    output logic       irq_valid,  // the next instruction must be interrupted
    output logic [5:0] irq_cause,
    output logic       irq_wake,   // WFI may finish

    output logic       tvm,
    output logic       tw,
    output logic       tsr,
    output priv_t      data_priv,  // the mode loads and stores are made in
    output logic       sum,
    output logic       mxr,
    output logic       pbmte,
    output logic [2:0] cbo_on,     // see decoder.sv
    output logic [1:0] pmm,        // how the addresses of loads and stores are masked
    output logic [1:0] pmm_user,   // or would be in U-mode without MXR
    output logic       tags_on,    // Zimt's instructions work, in this mode
    output logic       tags_check, // loads and stores may have to be checked
    output logic       tags_skip,  // but not those under MPRV
    output logic [63:12] tag_table,
    output logic [15:0] tags_excluded,
    output logic [63:0] stimecmp,
    output logic       lcofip,     // a counter has overflowed, or software says so
    output logic       satp_sv39,
    output logic [15:0] satp_asid,
    output logic [43:0] satp_ppn
);
  localparam logic [63:0] MISA = {2'd2, 36'b0, 26'((1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 5) | (1 << 8) | (1 << 12) | (1 << 18) | (1 << 20))};
  localparam logic [63:0] S_IRQS = (1 << IRQ_SSI) | (1 << IRQ_STI) | (1 << IRQ_SEI) | (1 << IRQ_LCOFI);
  localparam logic [63:0] M_IRQS = (1 << IRQ_MSI) | (1 << IRQ_MTI) | (1 << IRQ_MEI);
  // Every cause up to 15 but the reserved ones and ecall from M-mode.
  localparam logic [63:0] MEDELEG_MASK = 64'hb3ff;
  // cycle, time, instret and two hpmcounters; the others are always 0.
  localparam logic [63:0] COUNTER_MASK = 64'h1f;
  localparam logic [63:0] INHIBIT_MASK = 64'h1d;
  localparam logic [1:0]  EVENT_CYCLES = 2'd1, EVENT_INSTRET = 2'd2;

  priv_t       priv_q;
  logic        mie_q, mpie_q, mprv_q, tw_q, tvm_q, tsr_q;
  logic        sie_q, spie_q, spp_q, sum_q, mxr_q;
  logic [1:0]  mpp_q;
  logic [63:0] mie_reg_q;
  logic [63:0] mcounteren_q, mcountinhibit_q;
  logic [63:0] medeleg_q, mideleg_q;
  logic [63:0] scounteren_q;
  // The bits of mip that software sets. SEIP is the OR of its bit and the line.
  logic        ssip_q, stip_q, seip_q;
  // FIOM and the CBO bits, which are the lower 8 of both.
  logic [7:0]  menvcfg_q, senvcfg_q;
  logic        stce_q, pbmte_q;
  logic [1:0]  pmm_q;
  // Zimt: senvcfg.MT_MODE is 10, mstatus.MTAG_I, svittu and senvmtagexclude0.
  logic         mt_mode_q, mtag_i_q;
  logic [63:12] svittu_q;
  logic [15:0]  exclude_q;
  logic [63:0] stimecmp_q;
  logic        satp_sv39_q;
  logic [15:0] satp_asid_q;
  logic [43:0] satp_ppn_q;
  (* use_dsp = "yes" *)logic [63:0] mcycle_q, minstret_q;
  logic [1:0]  fs_q;
  logic [4:0]  fflags_q;
  logic [2:0]  frm_q;

  // hpmcounter3 and 4 with their events (Sscofpmf).
  typedef struct packed {
    logic       of;      // it has overflowed
    logic       minh;    // not to count in this mode
    logic       sinh;
    logic       uinh;
    logic [1:0] event_;  // or 0 to count nothing
  } hpm_event_t;

  logic             lcofip_q;
  hpm_event_t [1:0] event_q;
  logic [1:0]       tick_q, overflows;
  logic [1:0][63:0] hpm;
  assign lcofip = lcofip_q;

  logic known_event;
  assign known_event = wdata[55:2] == '0 && wdata[1:0] != 2'd3;

  // An instruction counts in the cycle after it retires, since that it does so is known
  // late. A CSR instruction that reads the counter comes later still.
  for (genvar i = 0; i < 2; i++) begin : g_hpm
    (* use_dsp = "yes" *)logic [63:0] hpm_q;
    logic inhibited, counts;
    assign hpm[i] = hpm_q;
    assign inhibited = mcountinhibit_q[3+i] || (priv_q == PRIV_M && event_q[i].minh)
        || (priv_q == PRIV_S && event_q[i].sinh) || (priv_q == PRIV_U && event_q[i].uinh);
    // Not the instruction that writes the counter.
    assign counts = (event_q[i].event_ == EVENT_CYCLES && !debug_mode)
        || (event_q[i].event_ == EVENT_INSTRET && retire
            && !(we && addr == CSR_MHPMCOUNTER3 + 12'(i)));
    assign overflows[i] = tick_q[i] && hpm_q == '1 && !event_q[i].of;

    always_ff @(posedge clk) begin
      tick_q[i] <= !rst && counts && !inhibited;
      if (rst) begin
        hpm_q      <= '0;
        event_q[i] <= '0;
      end else begin
        if (tick_q[i]) hpm_q <= hpm_q + 64'd1;
        if (overflows[i]) event_q[i].of <= 1'b1;
        if (we && addr == CSR_MHPMCOUNTER3 + 12'(i)) hpm_q <= wdata;
        if (we && addr == CSR_MHPMEVENT3 + 12'(i))
          event_q[i] <= '{
              of: wdata[63],
              minh: wdata[62],
              sinh: wdata[61],
              uinh: wdata[60],
              event_: known_event ? wdata[1:0] : 2'd0
          };
      end
    end
  end

  function automatic logic [63:0] event_csr(hpm_event_t e);
    return {e.of, e.minh, e.sinh, e.uinh, 58'b0, e.event_};
  endfunction

  localparam logic [1:0] FS_OFF = 2'd0, FS_DIRTY = 2'd3;

  assign privilege = priv_q;
  assign tvm       = tvm_q;
  assign tw        = tw_q;
  assign tsr       = tsr_q;
  assign data_priv = priv_q == PRIV_M && mprv_q && !debug_mode ? priv_t'(mpp_q) : priv_q;
  assign sum       = sum_q;
  assign mxr       = mxr_q;
  assign satp_sv39 = satp_sv39_q;
  assign satp_asid = satp_asid_q;
  assign satp_ppn  = satp_ppn_q;
  assign fp_on     = fs_q != FS_OFF;
  assign frm       = frm_q;
  assign pbmte     = pbmte_q;
  assign stimecmp  = stimecmp_q;
  // Of U-mode only, and not when MXR lets loads read code.
  assign pmm       = data_priv == PRIV_U && !mxr_q ? pmm_q : 2'b00;

  // Without masking the tag would be part of the address, so there are no tags then.
  assign pmm_user      = pmm_q;
  assign tags_on       = mt_mode_q && pmm_q != 2'b00 && priv_q == PRIV_U;
  assign tags_check    = mt_mode_q && pmm != 2'b00;
  assign tags_skip     = mtag_i_q;
  assign tag_table     = svittu_q;
  assign tags_excluded = exclude_q;

  logic [7:4] envcfg;
  assign envcfg = (menvcfg_q[7:4] | {4{priv_q == PRIV_M}}) & (senvcfg_q[7:4] | {4{priv_q != PRIV_U}});
  assign cbo_on = {envcfg[7], envcfg[6], envcfg[5:4] != 2'b00};

  logic [1:0] fs;
  logic [4:0] fflags, fflags_now;
  logic [4:0] fp_flags_q;
  logic       fp_written_q;

  // What the FPU reports comes late, and takes effect from registers. A CSR instruction
  // commits two cycles after a floating-point one at the earliest, so it sees that.
  // Flags that were set already do not make the state dirty.
  always_ff @(posedge clk) begin
    fp_flags_q   <= rst ? '0 : fp_flags;
    fp_written_q <= !rst && fp_written;
  end
  assign fflags = fflags_q | fp_flags_q;
  assign fs     = fp_written_q || fflags != fflags_q ? FS_DIRTY : fs_q;

  // Only the testbench reads these: the state with the instruction that retires.
  /* verilator lint_off UNUSEDSIGNAL */
  logic [1:0] fs_now;
  /* verilator lint_on UNUSEDSIGNAL */
  assign fflags_now = fflags | fp_flags;
  assign fs_now     = fp_written || fflags_now != fflags ? FS_DIRTY : fs;

  // ------------------------------------------------------------ read side

  logic [63:0] mstatus, sstatus, mip, mip_live, mip_stored, menvcfg, senvcfg, satp;

  always_comb begin
    sstatus = '0;
    sstatus[1] = sie_q;
    sstatus[5] = spie_q;
    sstatus[8] = spp_q;
    sstatus[14:13] = fs;
    sstatus[18] = sum_q;
    sstatus[19] = mxr_q;
    sstatus[33:32] = 2'd2;  // UXL
    sstatus[63] = fs == FS_DIRTY;  // SD

    mstatus = sstatus;
    mstatus[3] = mie_q;
    mstatus[7] = mpie_q;
    mstatus[12:11] = mpp_q;
    mstatus[17] = mprv_q;
    mstatus[20] = tvm_q;
    mstatus[21] = tw_q;
    mstatus[22] = tsr_q;
    mstatus[35:34] = 2'd2;  // SXL
    mstatus[40] = mtag_i_q;
  end

  always_comb begin
    mip_stored = '0;
    mip_stored[IRQ_SSI] = ssip_q;
    mip_stored[IRQ_STI] = stip_q;
    mip_stored[IRQ_SEI] = seip_q;

    mip = mip_stored;
    mip[IRQ_LCOFI] = irq_lines_seen[5];
    if (stce_q) mip[IRQ_STI] = irq_lines_seen[4];
    if (irq_lines_seen[3]) mip[IRQ_SEI] = 1'b1;
    {mip[IRQ_MEI], mip[IRQ_MTI], mip[IRQ_MSI]} = irq_lines_seen[2:0];

    mip_live = mip_stored;
    mip_live[IRQ_LCOFI] = irq_lines[5];
    if (stce_q) mip_live[IRQ_STI] = irq_lines[4];
    if (irq_lines[3]) mip_live[IRQ_SEI] = 1'b1;
    {mip_live[IRQ_MEI], mip_live[IRQ_MTI], mip_live[IRQ_MSI]} = irq_lines[2:0];
  end

  assign menvcfg = {stce_q, pbmte_q, 54'b0, menvcfg_q};
  assign senvcfg = {28'b0, mt_mode_q, 1'b0, pmm_q, 24'b0, senvcfg_q};
  assign satp    = {satp_sv39_q, 3'b0, satp_asid_q, satp_ppn_q};

  // Counters stop in debug mode, and MPRV does nothing there. Interrupts wait during a
  // single step.
  logic        dcsr_ebreakm_q, dcsr_ebreaks_q, dcsr_ebreaku_q, dcsr_step_q;
  logic [2:0]  dcsr_cause_q;
  logic [1:0]  dcsr_prv_q;
  logic [63:0] dcsr, tdata1;

  assign dcsr = {32'b0, 4'd4, 12'b0, dcsr_ebreakm_q, 1'b0, dcsr_ebreaks_q, dcsr_ebreaku_q,
                 1'b0, 1'b1, 1'b0, dcsr_cause_q, 3'b0, dcsr_step_q, dcsr_prv_q};
  assign debug_step   = dcsr_step_q;
  assign debug_ebreak = priv_q == PRIV_M ? dcsr_ebreakm_q
      : priv_q == PRIV_S ? dcsr_ebreaks_q : dcsr_ebreaku_q;

  // Triggers are mcontrol6, that enter debug mode and compare for equality. They are the
  // debugger's alone: programs, in M-mode too, find that the core has none.
  localparam int TRIGGER_BITS = $clog2(TRIGGERS);
  logic [TRIGGER_BITS-1:0] tselect_q;
  /* verilator lint_off UNUSEDSIGNAL */  // the address is read elsewhere
  trigger_t                trigger;
  /* verilator lint_on UNUSEDSIGNAL */
  assign trigger = triggers[tselect_q];
  assign tdata1  = {4'd6, 1'b1, 43'b0, 4'd1, 5'b0, trigger.m, 1'b0, trigger.s, trigger.u,
                    trigger.execute, trigger.store, trigger.load};

  // ------------------------------------------------------------ saved CSRs

  // Where they are: bit 3 is set for M-mode's. xscratch is 0.
  localparam logic [2:0] EPC = 3'd1, CAUSE = 3'd2, TVAL = 3'd3, TVEC = 3'd4;
  localparam logic [3:0] DPC = 4'd5, STIMECMP = 4'd6, TDATA2 = 4'd14;  // and 15

  // The last digit and the bit above it tell most apart.
  /* verilator lint_off UNUSEDSIGNAL */
  function automatic logic [3:0] saved_index(logic [11:0] number);
    if (number[10]) return number[4] ? DPC : TDATA2 | 4'(tselect_q);
    if (number[3:2] == 2'b11) return STIMECMP;
    return {number[9], number[6] ? {1'b0, number[1:0]} : TVEC};
  endfunction
  /* verilator lint_on UNUSEDSIGNAL */

  typedef enum logic [1:0] {
    SAVE_NONE,
    SAVE_CAUSE,
    SAVE_TVAL
  } save_t;

  (* ram_style = "distributed" *)logic [63:0] saved_q[16];
  save_t       save_q;
  logic        save_m_q, save_irq_q;
  logic        is_saved, saved_we, trap_to_s;
  logic [3:0]  saved_raddr, saved_waddr;
  logic [63:0] saved, saved_wdata;

  initial for (int i = 0; i < 16; i++) saved_q[i] = 4'(i) == STIMECMP ? '1 : '0;

  assign is_saved = addr inside {CSR_MTVEC, CSR_MSCRATCH, CSR_MEPC, CSR_MCAUSE, CSR_MTVAL,
                                 CSR_STVEC, CSR_SSCRATCH, CSR_SEPC, CSR_SCAUSE, CSR_STVAL, CSR_DPC,
                                 CSR_STIMECMP, CSR_TDATA2};

  // MRET and SRET have the bit that tells the modes apart where a CSR's address has it.
  always_comb begin
    if (trap) saved_raddr = {!trap_to_s, TVEC};
    else if (debug_launch) saved_raddr = DPC;
    else if (valid) saved_raddr = saved_index(addr);
    else saved_raddr = {addr[9], EPC};
  end
  assign saved = saved_q[saved_raddr];

  always_comb begin
    saved_we    = 1'b1;
    saved_waddr = saved_index(addr);
    saved_wdata = wdata;
    if (save_q == SAVE_CAUSE) begin
      saved_waddr = {save_m_q, CAUSE};
      saved_wdata = {save_irq_q, 57'b0, trap_cause};
    end else if (save_q == SAVE_TVAL) begin
      saved_waddr = {save_m_q, TVAL};
      saved_wdata = trap_tval;
    end else if (trap || debug_enter) begin
      saved_waddr = debug_enter ? DPC : {!trap_to_s, EPC};
      saved_wdata = trap_pc;
    end else begin
      saved_we = we && is_saved;
      // A reserved tvec mode leaves the old mode in place.
      if (saved_waddr[2:0] == TVEC && wdata[1]) saved_wdata[1:0] = saved[1:0];
      if (saved_waddr[2:0] == EPC || saved_waddr == DPC) saved_wdata[0] = 1'b0;
    end
  end

  always_ff @(posedge clk) begin
    if (saved_we) saved_q[saved_waddr] <= saved_wdata;

    // As reset ends `trap_cause` is 0.
    if (rst) {save_q, save_m_q, save_irq_q} <= {SAVE_CAUSE, 1'b1, 1'b0};
    else begin
      unique case (save_q)
        SAVE_CAUSE: save_q <= SAVE_TVAL;
        SAVE_TVAL:  save_q <= SAVE_NONE;
        default: if (trap) {save_q, save_m_q, save_irq_q} <= {SAVE_CAUSE, !trap_to_s, trap_irq};
      endcase
    end
  end

  logic exists;

  always_comb begin
    exists = 1'b1;
    rdata  = '0;
    unique case (addr) inside
      CSR_FFLAGS:                rdata = {59'b0, fflags};
      CSR_FRM:                   rdata = {61'b0, frm_q};
      CSR_FCSR:                  rdata = {56'b0, frm_q, fflags};
      CSR_CYCLE, CSR_MCYCLE:     rdata = mcycle_q;
      CSR_TIME:                  rdata = mtime;
      CSR_INSTRET, CSR_MINSTRET: rdata = minstret_q;
      CSR_MVENDORID, CSR_MIMPID, CSR_MCONFIGPTR: rdata = '0;
      CSR_MHARTID: rdata = HART_ID;
      CSR_MARCHID:               rdata = 64'd1;
      CSR_SSTATUS:               rdata = sstatus;
      CSR_SIE:                   rdata = mie_reg_q & mideleg_q;
      CSR_SCOUNTEREN:            rdata = scounteren_q;
      CSR_SENVCFG:               rdata = senvcfg;
      CSR_SIP:                   rdata = mip & mideleg_q;
      CSR_SVITTU:                {exists, rdata} = {zimt, svittu_q, 12'b0};
      CSR_SENVMTAGEXCLUDE0:      {exists, rdata} = {zimt, 48'b0, exclude_q};
      // For tags that only 7 bits can hold.
      CSR_SENVMTAGEXCLUDE1:      exists = zimt;
      CSR_SATP:                  rdata = satp;
      CSR_MSTATUS:               rdata = mstatus;
      CSR_MEDELEG:               rdata = medeleg_q;
      CSR_MIDELEG:               rdata = mideleg_q;
      CSR_MISA:                  rdata = MISA;
      CSR_MIE:                   rdata = mie_reg_q;
      CSR_MCOUNTEREN:            rdata = mcounteren_q;
      CSR_MENVCFG:               rdata = menvcfg;
      CSR_MCOUNTINHIBIT:         rdata = mcountinhibit_q;
      CSR_MTVEC, CSR_MSCRATCH, CSR_MEPC, CSR_MCAUSE, CSR_MTVAL, CSR_STVEC, CSR_SSCRATCH,
      CSR_SEPC, CSR_SCAUSE, CSR_STVAL, CSR_STIMECMP:        rdata = saved;
      CSR_MIP:                   rdata = mip;
      CSR_MHPMCOUNTER3, CSR_HPMCOUNTER3:                    rdata = hpm[0];
      CSR_MHPMCOUNTER3 + 12'd1, CSR_HPMCOUNTER3 + 12'd1:    rdata = hpm[1];
      CSR_MHPMEVENT3:                                       rdata = event_csr(event_q[0]);
      CSR_MHPMEVENT3 + 12'd1:                               rdata = event_csr(event_q[1]);
      CSR_DCSR:                  {exists, rdata} = {debug_mode, dcsr};
      CSR_DPC:                   {exists, rdata} = {debug_mode, saved};
      CSR_TSELECT:               {exists, rdata} = {debug_mode, 64'(tselect_q)};
      CSR_TDATA1:                {exists, rdata} = {debug_mode, tdata1};
      CSR_TDATA2:                {exists, rdata} = {debug_mode, saved};
      CSR_TINFO:                 {exists, rdata} = {debug_mode, 64'h0100_0040};
      CSR_SCOUNTOVF:
      rdata = {59'b0, {event_q[1].of, event_q[0].of} & (mcounteren_q[4:3] | {2{priv_q == PRIV_M}}), 3'b0};
      // The other counters and their events must be there but may be hardwired to zero.
      [12'hb05 : 12'hb1f], [12'hc05 : 12'hc1f], [12'h325 : 12'h33f]: rdata = '0;
      default:                   exists = 1'b0;
    endcase
  end

  logic counter_denied;
  assign counter_denied = addr[11:5] == CSR_CYCLE[11:5]
      && ((priv_q != PRIV_M && !mcounteren_q[{1'b0, addr[4:0]}])
          || (priv_q == PRIV_U && !scounteren_q[{1'b0, addr[4:0]}]));

  assign illegal = valid && (!exists
      || priv_q < priv_t'(addr[9:8])
      || (writes && addr[11:10] == 2'b11)
      || (addr == CSR_SATP && priv_q == PRIV_S && tvm_q)
      || (addr inside {CSR_FFLAGS, CSR_FRM, CSR_FCSR} && !fp_on)
      || (addr == CSR_STIMECMP && priv_q != PRIV_M && !(stce_q && mcounteren_q[1]))
      || counter_denied);

  // ----------------------------------------------------------- write side

  logic we;
  logic [63:0] wdata, set_base;
  assign we = commit && writes && !illegal;

  // Setting or clearing a bit of mip must not latch the PLIC's line into the
  // stored SEIP, so the write starts from the stored bits.
  assign set_base = addr inside {CSR_MIP, CSR_SIP} ? mip_stored : rdata;

  always_comb begin
    unique case (op)
      2'b10:   wdata = set_base | operand;
      2'b11:   wdata = set_base & ~operand;
      default: wdata = operand;
    endcase
  end

  // An overflow since the instruction read mip must not be lost, so this bit is changed
  // where it is.
  logic lcofip_next;
  always_comb begin
    lcofip_next = lcofip_q;
    if (we && (addr == CSR_MIP || (addr == CSR_SIP && mideleg_q[IRQ_LCOFI])))
      unique case (op)
        2'b10:   lcofip_next = lcofip_q || operand[IRQ_LCOFI];
        2'b11:   lcofip_next = lcofip_q && !operand[IRQ_LCOFI];
        default: lcofip_next = operand[IRQ_LCOFI];
      endcase
  end

  always_ff @(posedge clk) lcofip_q <= !rst && (lcofip_next || overflows != '0);

  // The reserved CBIE turns into 0.
  function automatic logic [7:0] legal_envcfg(logic [3:0] cbo, logic fiom);
    return {cbo[3:2], cbo[1:0] == 2'b10 ? 2'b00 : cbo[1:0], 3'b0, fiom};
  endfunction

  // The write to mcountinhibit already governs the instruction that makes it.
  logic inhibit_cycle, inhibit_instret;
  assign {inhibit_instret, inhibit_cycle} = we && addr == CSR_MCOUNTINHIBIT
      ? {wdata[2], wdata[0]} : {mcountinhibit_q[2], mcountinhibit_q[0]};

  // Traps from S and U go to S-mode if delegated.
  assign trap_to_s = priv_q != PRIV_M
      && (trap_irq ? mideleg_q[trap_cause] : medeleg_q[trap_cause]);

  always_ff @(posedge clk) begin
    if (rst) begin
      priv_q          <= PRIV_M;
      mie_q           <= 1'b0;
      mpie_q          <= 1'b0;
      mpp_q           <= PRIV_U;
      mprv_q          <= 1'b0;
      tw_q            <= 1'b0;
      tvm_q           <= 1'b0;
      tsr_q           <= 1'b0;
      sie_q           <= 1'b0;
      spie_q          <= 1'b0;
      spp_q           <= 1'b0;
      sum_q           <= 1'b0;
      mxr_q           <= 1'b0;
      medeleg_q       <= '0;
      mideleg_q       <= '0;
      scounteren_q    <= '0;
      ssip_q          <= 1'b0;
      stip_q          <= 1'b0;
      seip_q          <= 1'b0;
      senvcfg_q       <= '0;
      pmm_q           <= '0;
      mt_mode_q       <= 1'b0;
      mtag_i_q        <= 1'b0;
      svittu_q        <= '0;
      exclude_q       <= '0;
      stimecmp_q      <= '1;  // though its copy keeps what it was, until it is written
      satp_sv39_q     <= 1'b0;
      satp_asid_q     <= '0;
      satp_ppn_q      <= '0;
      mie_reg_q       <= '0;
      mcounteren_q    <= '0;
      mcountinhibit_q <= '0;
      menvcfg_q       <= '0;
      stce_q          <= 1'b0;
      pbmte_q         <= 1'b0;
      mcycle_q        <= '0;
      minstret_q      <= '0;
      fs_q            <= FS_OFF;
      fflags_q        <= '0;
      frm_q           <= '0;
      {dcsr_ebreakm_q, dcsr_ebreaks_q, dcsr_ebreaku_q, dcsr_step_q, dcsr_cause_q} <= '0;
      dcsr_prv_q      <= PRIV_M;
      tselect_q       <= '0;
      triggers        <= '0;
    end else begin
      fs_q     <= fs;
      fflags_q <= fflags;

      if (!inhibit_cycle && !debug_mode) mcycle_q <= mcycle_q + 64'd1;
      if (retire && !inhibit_instret) minstret_q <= minstret_q + 64'd1;

      // Later assignments win, so a write to a counter replaces its increment.
      if (we)
        unique case (addr)
          CSR_FFLAGS: {fs_q, fflags_q} <= {FS_DIRTY, wdata[4:0]};
          CSR_FRM:    {fs_q, frm_q} <= {FS_DIRTY, wdata[2:0]};
          CSR_FCSR:   {fs_q, frm_q, fflags_q} <= {FS_DIRTY, wdata[7:0]};
          CSR_SSTATUS, CSR_MSTATUS: begin
            fs_q   <= wdata[14:13];
            sie_q  <= wdata[1];
            spie_q <= wdata[5];
            spp_q  <= wdata[8];
            sum_q  <= wdata[18];
            mxr_q  <= wdata[19];
            if (addr == CSR_MSTATUS) begin
              mie_q  <= wdata[3];
              mpie_q <= wdata[7];
              if (wdata[12:11] != 2'b10) mpp_q <= wdata[12:11];
              mprv_q <= wdata[17];
              tvm_q  <= wdata[20];
              tw_q   <= wdata[21];
              tsr_q  <= wdata[22];
              mtag_i_q <= wdata[40] && zimt;
            end
          end
          CSR_SIE:           mie_reg_q <= (mie_reg_q & ~mideleg_q) | (wdata & mideleg_q);
          CSR_SCOUNTEREN:    scounteren_q <= wdata & COUNTER_MASK;
          CSR_SENVCFG: begin
            senvcfg_q <= legal_envcfg(wdata[7:4], wdata[0]);
            if (wdata[33:32] != 2'b01) pmm_q <= wdata[33:32];
            if (!wdata[34]) mt_mode_q <= wdata[35] && zimt;
          end
          CSR_SVITTU:        svittu_q <= wdata[63:12];
          // One tag at least has to be left.
          CSR_SENVMTAGEXCLUDE0: exclude_q <= {wdata[15:1], wdata[0] && wdata[15:1] != '1};
          CSR_STIMECMP:      stimecmp_q <= wdata;
          CSR_SIP:           if (mideleg_q[IRQ_SSI]) ssip_q <= wdata[IRQ_SSI];
          // A write with an unsupported mode has no effect at all.
          CSR_SATP:
          if (wdata[62:60] == 3'b0) {satp_sv39_q, satp_asid_q, satp_ppn_q} <= {wdata[63], wdata[59:0]};
          CSR_MEDELEG:       medeleg_q <= wdata & (MEDELEG_MASK | 64'(zimt) << EXC_SOFTWARE_CHECK);
          CSR_MIDELEG:       mideleg_q <= wdata & S_IRQS;
          CSR_MIP: begin
            ssip_q <= wdata[IRQ_SSI];
            if (!stce_q) stip_q <= wdata[IRQ_STI];
            seip_q <= wdata[IRQ_SEI];
          end
          CSR_MIE:           mie_reg_q <= wdata & (S_IRQS | M_IRQS);
          CSR_MCOUNTEREN:    mcounteren_q <= wdata & COUNTER_MASK;
          CSR_MENVCFG:       {stce_q, pbmte_q, menvcfg_q} <= {wdata[63:62], legal_envcfg(wdata[7:4], wdata[0])};
          CSR_MCOUNTINHIBIT: mcountinhibit_q <= wdata & INHIBIT_MASK;
          CSR_MCYCLE:        mcycle_q <= wdata;
          CSR_MINSTRET:      minstret_q <= wdata;
          CSR_DCSR: begin
            {dcsr_ebreakm_q, dcsr_ebreaks_q, dcsr_ebreaku_q} <= {wdata[15], wdata[13:12]};
            dcsr_step_q <= wdata[2];
            if (wdata[1:0] != 2'b10) dcsr_prv_q <= wdata[1:0];
          end
          CSR_TSELECT:
          if (wdata < 64'(TRIGGERS)) tselect_q <= wdata[TRIGGER_BITS-1:0];
          CSR_TDATA1:
          for (int i = 0; i < TRIGGERS; i++)
            if (tselect_q == TRIGGER_BITS'(i))
              {triggers[i].m, triggers[i].s, triggers[i].u, triggers[i].execute, triggers[i].store,
               triggers[i].load} <= {wdata[6], wdata[4:0]};
          CSR_TDATA2:
          for (int i = 0; i < TRIGGERS; i++)
            if (tselect_q == TRIGGER_BITS'(i)) triggers[i].address <= wdata;
          default: ;
        endcase

      if (trap && trap_to_s) begin
        spp_q    <= priv_q == PRIV_S;
        spie_q   <= sie_q;
        sie_q    <= 1'b0;
        priv_q   <= PRIV_S;
      end else if (trap) begin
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

      if (debug_enter) begin
        dcsr_cause_q <= debug_cause;
        dcsr_prv_q   <= priv_q;
        priv_q       <= PRIV_M;
      end
      if (debug_launch && debug_resume) begin
        priv_q <= priv_t'(dcsr_prv_q);
        if (dcsr_prv_q != PRIV_M) mprv_q <= 1'b0;
      end

      if (sret) begin
        priv_q <= spp_q ? PRIV_S : PRIV_U;
        sie_q  <= spie_q;
        spie_q <= 1'b1;
        spp_q  <= 1'b0;
        mprv_q <= 1'b0;
      end
    end
  end

  always_comb begin
    target = saved;
    if (trap) target[1:0] = 2'b00;
    target[63:2] = target[63:2] + (trap && trap_irq && saved[0] ? {56'b0, trap_cause} : '0);
    if (debug_launch && !debug_resume) target = DEBUG_PROGRAM;
  end

  // ---------------------------------------------------------- interrupts

  logic [63:0] pending, to_m, to_s, taken;
  assign pending  = mip_live & mie_reg_q;
  assign irq_wake = (mip & mie_reg_q) != '0;

  // An interrupt for M-mode beats any for S-mode.
  assign to_m = priv_q != PRIV_M || mie_q ? pending & ~mideleg_q : '0;
  assign to_s = priv_q == PRIV_U || (priv_q == PRIV_S && sie_q) ? pending & mideleg_q : '0;
  assign taken = to_m != '0 ? to_m : to_s;
  assign irq_valid = taken != '0 && !irq_off;

  always_comb begin
    if (taken[IRQ_MEI]) irq_cause = 6'(IRQ_MEI);
    else if (taken[IRQ_MSI]) irq_cause = 6'(IRQ_MSI);
    else if (taken[IRQ_MTI]) irq_cause = 6'(IRQ_MTI);
    else if (taken[IRQ_SEI]) irq_cause = 6'(IRQ_SEI);
    else if (taken[IRQ_SSI]) irq_cause = 6'(IRQ_SSI);
    else if (taken[IRQ_STI]) irq_cause = 6'(IRQ_STI);
    else irq_cause = 6'(IRQ_LCOFI);
  end
endmodule
