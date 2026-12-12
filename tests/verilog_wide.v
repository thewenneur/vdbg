`timescale 1ns/1ns
module widev;
  reg [199:0] a, b;
  reg signed [139:0] s, t;
  reg [399:0] p;
  initial begin
    a = 200'hEF0123456789ABCDEFFEDCBA98765432100F1E2D3C4B5A6978;
    b = 200'h1000000000000000000000001000001;
    #1;
    $display("%h %h %h", a + b, a - b, a + 200'd1);
    p = a * b;
    $display("%h %h %h", p, a / b, a % b);
    $display("%b%b%b%b %h %h", a > b, a == b, a <= a, b < 5, a << 77, a >> 101);
    s = -140'sd5; t = 140'sh7FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF;
    $display("%h %h %h %h %b %0d %0d", s * 3, s + t, t / s, t % s, s < t, s, t);
    $display("%d|%d", a, s);
  end
endmodule
