module core #(parameter W = 8) (input [W-1:0] a, output [W-1:0] y);
  `include "ops.vh"
  assign y = increment(a);
endmodule

module top;
  wire [7:0] x, y;
  core #(.W(8)) u_core (.a(x), .y(y));
endmodule
