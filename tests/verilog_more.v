// More of Verilog: texts as parameters, delays in assignments, `$monitor`, events,
// `disable`, gates, files, `defparam`, arrays of several dimensions, names into generate
// blocks. Every testbench prints the same lines as Icarus Verilog 12.

module more_mem #(parameter FILE = "none.hex", parameter NAME = "abc") (output [7:0] q);
  reg [7:0] m [0:3];
  initial begin
    $readmemh(FILE, m);
    $display("%s %h %h", NAME, m[0], m[3]);
  end
  assign q = m[1];
  generate
    if (NAME == "xyz") begin : named
      initial $display("named xyz");
    end
  endgenerate
endmodule

module text_tb;
  wire [7:0] q;
  more_mem #(.FILE("verilog_inc.hex"), .NAME("xyz")) u (q);
  initial #1 $display("%h", q);
endmodule

module delay_tb;
  reg clk = 0;
  reg [3:0] a = 0, b;
  wire [3:0] c;
  assign #2 c = a;
  always #5 clk = ~clk;
  always @(posedge clk) begin
    a <= #1 a + 1;
    b = #2 a;
  end
  initial begin
    $monitor("%0t a=%d b=%d c=%d", $time, a, b, c);
    #40 $finish;
  end
endmodule

module misc_tb;
  event e;
  reg [3:0] a;
  time tt;
  integer f, g;
  reg [7:0] back [0:1];
  wire x, y, z, w1;
  reg p = 1, q = 0;
  and g1 (x, p, q);
  or g2 (y, p, q);
  not (z, p);
  xnor #3 g3 (w1, p, q);
  initial begin : blk
    #2 a = 1;
    #3 a = 2;
    $display("%0t %d", $time, a);
    -> e;
    tt = $time;
    $display("%0d %b %b %b %b", tt, x, y, z, w1);
    f = $fopen("more.hex", "w");
    g = $fopen("more2.hex");
    $fdisplay(f, "a%0d", a);
    $fwrite(f, "1");
    $fwrite(f, "%0d\n", a);
    $fdisplay(g | 1, "%0d5", a);
    $fclose(f);
    $fclose(g);
    $readmemh("more.hex", back);
    $display("%h %h", back[0], back[1]);
    $readmemh("more2.hex", back, 1, 1);
    $display("%h %h", back[0], back[1]);
    a = 7;
    #1 q = 1;
    if (a == 7) disable blk;
    $display("never");
  end
  always @(e) $display("event at %0t", $time);
  initial #20 begin
    $display("%b %b %b %b", x, y, z, w1);
    $finish;
  end
endmodule

module more_sub;
  parameter W = 3;
  initial $display("%m W=%0d", W);
endmodule

module defparam_tb;
  defparam u.W = 5;
  more_sub u ();
  more_sub #(4) v ();
endmodule

module dims_tb;
  reg [7:0] m [0:1][0:2];
  integer i, j;
  reg [3:0][7:0] p;
  reg [1:0][1:0][3:0] q;
  reg [7:0] c [3:0][1:0];
  wire [7:0] w = m[1][1];
  wire [3:0] n = p[1][7:4];
  initial begin
    for (i = 0; i < 2; i = i + 1)
      for (j = 0; j < 3; j = j + 1)
        m[i][j] = i * 16 + j;
    $display("%h %h", m[1][2], m[0][1]);
    p = 32'h11223344;
    $display("%h %h %h", p[2], p[0][3:0], p[3:2]);
    p[1] = 8'haa;
    p[0][7:4] = 4'hf;
    $display("%h", p);
    q = 16'h1234;
    $display("%h %h %h %b", q[1], q[0][1], q[1][0], q[0][0][2]);
    q[1][0] = 4'hc;
    q[0][1][0] = 1;
    $display("%h", q);
    for (i = 0; i < 4; i = i + 1)
      for (j = 0; j < 2; j = j + 1)
        c[i][j] <= i * 2 + j;
    #1 $display("%h %h %h %h %h", c[3][1], c[0][0], c[2][1], w, n);
  end
endmodule

module more_leaf (output [3:0] o);
  reg [3:0] v;
  assign o = v;
endmodule

module names_tb;
  parameter P = 1;
  genvar i;
  wire [3:0] o [0:1];
  generate
    for (i = 0; i < 2; i = i + 1) begin : g
      reg [3:0] r;
      initial r = i + 3;
      more_leaf u (o[i]);
      initial u.v = i + 8;
    end
    if (P) begin : blk
      reg [3:0] z;
      initial z = 9;
    end
  endgenerate
  initial #1 $display("%d %d %d %d %d %d", g[0].r, g[1].r, blk.z, g[1].u.v, o[0], o[1]);
endmodule
