`timescale 1ns/1ns
module locals_v;
  reg [7:0] mem [3:0];
  reg [15:0] up [1:3];
  integer i;
  initial begin
    for (i = 0; i < 4; i = i + 1) mem[i] = 8'h10 + i;
    up[1] = 16'hBEEF; up[3] = 16'h1234;
    #1 $display("%h", mem[2]);
  end
endmodule
