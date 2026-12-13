// Real numbers: variables, parameters, arithmetic, functions, delays and formats. The same
// lines as Icarus Verilog 12.
`timescale 1ns/1ps
module real_sub #(parameter real GAIN = 1.5, parameter integer N = 2) (); 
  initial $display("%m %f %0d", GAIN * N, N);
endmodule
module real_tb; 
  parameter real PERIOD = 10.0; localparam HALF = PERIOD / 2; localparam real K = 3;
  real r, s; integer i; reg clk = 0; reg [7:0] b; realtime rt; reg [63:0] bits;
  real arr [0:2];
  real_sub u(); real_sub #(.GAIN(0.25), .N(4)) v(); 
  function real half(input real x); half = x / 2.0; endfunction
  always #(PERIOD/2) clk = ~clk;
  initial begin
    r = 1.5; s = r * 2 + 1; $display("%f %g %e %0.2f %8.3f|", r, s, s, r / 3, r);
    i = r; b = 2.5; $display("%0d %0d %0d", i, b, $rtoi(2.9));
    i = 7; r = i / 2; s = i / 2.0; $display("%g %g", r, s);
    r = -0.75; $display("%g %g %g %g", r, $sqrt(16.0), $pow(2, 10), $floor(-1.5));
    if (r < 0) $display("neg"); if (s >= 3.5 && r != 0.0) $display("cmp ok");
    #2.5 $display("%0t %f", $time, $realtime);
    rt = $realtime; $display("%g %g %g", rt, HALF, K);
    #(HALF) $display("%f %b", $realtime, clk);
    arr[1] = 4.25; arr[2] = arr[1] + 1; $display("%g %g %g", arr[0], arr[1], arr[2]);
    $display("%g %g", half(5), half(arr[1]) * 2.0);
    bits = $realtobits(1.0); $display("%h %g", bits, $bitstoreal(bits));
    r = (i > 3) ? 1.25 : 2; $display("%g", r);
    r = 1e-5; s = 123456789.0; $display("%g %g %g %g", r, s, 0.0001, 100000.0);
    $display("%g %g", 1.0e6, 2.5e-7);
    r = 3;
    #1.23 $display("%0t", $time); $finish;
  end
endmodule
