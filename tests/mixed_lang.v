// An accumulator with a registered sum.
module acc #(parameter WIDTH = 8, parameter STEP = 1) (
  input  wire clk,
  input  wire rst,
  input  wire [WIDTH-1:0] din,
  output reg  [WIDTH-1:0] sum,
  output wire odd
);
  assign odd = sum[0];
  always @(posedge clk or posedge rst)
    if (rst) sum <= {WIDTH{1'b0}};
    else sum <= sum + din + STEP;
endmodule
