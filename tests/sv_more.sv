// `fork` with `join`, `join_any` and `join_none`, `assert`, supply nets, wires that are
// not declared. `fork_tb` prints the same lines as Icarus Verilog 12.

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
