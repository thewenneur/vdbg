// `fork` with `join`, `join_any` and `join_none`, `assert`, supply nets, wires that are
// not declared, strings. `fork_tb` and `string_tb` print the same lines as Icarus Verilog 12.

module more_parity (input [3:0] a, output o);
  assign o = ^a;
endmodule

module fork_tb;
  logic [3:0] a, b;
  supply1 vdd;
  supply0 gnd;
  integer i;
  more_parity u (a, par);
  and (both, par, vdd);
  task automatic pulse(input [3:0] v, input integer d);
    begin
      #d b = v;
    end
  endtask
  initial begin
    fork
      #2 a = 1;
      begin
        #3 a = 2;
      end
    join
    $display("%0t %d %b %b %b %b", $time, a, par, both, vdd, gnd);
    fork
      #5 a = 3;
      #1 a = 7;
    join_any
    $display("%0t %d", $time, a);
    fork
      pulse(5, 2);
      pulse(6, 4);
    join
    $display("%0t %d", $time, b);
    fork
      begin
        fork
          #1 a = 8;
          #2 b = 9;
        join
        $display("in %0t", $time);
      end
    join_none
    #10 $display("%0t %d %d", $time, a, b);
    for (i = 0; i < 2; i = i + 1) begin
      fork
        #1 a = i;
        #2 b = i;
      join
      $display("%0t %d %d", $time, a, b);
    end
    assert (a == 1) $display("ok");
    else $display("bad %d", a);
    assert (a == 3)
    else $display("bad %d", a);
  end
endmodule

module assert_tb;
  logic [3:0] a = 2;
  initial begin
    #1 assert (a == 3);
    $info("i %0d", a);
    $warning("w");
    $error("e %h", a);
    #1 $fatal(1, "f %0d", a);
    $display("never");
  end
endmodule

module string_tb;
  string s, u = "init"; string name = "abc"; int n = 5; real r = 2.5; logic [8*6-1:0] old;
  function string tag(input string a, input int i); tag = $sformatf("%s[%0d]", a, i); endfunction
  initial begin
    s = "hello"; $display("%s|%s|%s", s, u, name); $display(s);
    s = $sformatf("%s-%0d-%0.1f-%h", name, n, r, 8'hab); $display("%s", s);
    if (s == "abc-5-2.5-ab") $display("eq"); if (name != "abd") $display("ne");
    u = s; $display("%s", u);
    $sformat(s, "n=%0d", n + 1); $display("%s", s);
    $swrite(old, "x%0d", n); $display("%s|", old);
    $display("%s %s", tag("sig", 3), tag(name, n));
    u = ""; if (u == "") $display("empty");
    $display("[%s]", $sformatf("%0d%%", 50));
  end
endmodule
