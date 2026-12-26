// Eight ring oscillators, for rtl/soc/entropy.sv to sample. Each is a loop of three LUTs that
// invert, so it has no level to rest at, and its edges go around for as long as `on` is high: I
// expect a period of 2 to 4 ns. Thermal noise moves each edge a little, and that adds up.
//
// Vivado takes a loop of logic for a mistake, and would simplify this one. DONT_TOUCH is against
// that, and nexys_a7.xdc has the rest: it allows these loops and no others, and keeps them out of
// the timing analysis. RLOC puts the LUTs of a ring into one slice, in a set of its own for each
// ring as HU_SET counts the instance into the name.
//
// Not tried yet: nothing of this has been through Vivado.
module rings (
    input  logic       on,
    output logic [7:0] out
);
  for (genvar i = 0; i < 8; i++) begin : g_ring
    ring_oscillator ring (.on, .out(out[i]));
  end
endmodule

(* DONT_TOUCH = "TRUE" *)
module ring_oscillator (
    input  logic on,
    output logic out
);
  (* DONT_TOUCH = "TRUE" *) logic [2:0] stage;

  // O = !(I0 && I1), at 1 while the ring is off.
  (* DONT_TOUCH = "TRUE", HU_SET = "ring", RLOC = "X0Y0" *)
  LUT2 #(.INIT(4'b0111)) gate (.O(stage[0]), .I0(stage[2]), .I1(on));
  (* DONT_TOUCH = "TRUE", HU_SET = "ring", RLOC = "X0Y0" *)
  LUT1 #(.INIT(2'b01)) second (.O(stage[1]), .I0(stage[0]));
  (* DONT_TOUCH = "TRUE", HU_SET = "ring", RLOC = "X0Y0" *)
  LUT1 #(.INIT(2'b01)) third (.O(stage[2]), .I0(stage[1]));

  assign out = stage[2];
endmodule
