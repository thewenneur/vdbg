-- Generics of a package that are types and subprograms: a stack and a scoreboard, each
-- instantiated twice. Checked against GHDL 4.1.
package stack_pkg is
  generic (type element; depth : positive := 4; function show(e : element) return string);
  type stack is protected
    procedure push(e : element);
    impure function pop return element;
    impure function count return natural;
  end protected;
  function twice(e : element) return string;
end package;
package body stack_pkg is
  type store is array (1 to depth) of element;
  type stack is protected body
    variable items : store; variable n : natural := 0;
    procedure push(e : element) is begin n := n + 1; items(n) := e; end;
    impure function pop return element is begin n := n - 1; return items(n + 1); end;
    impure function count return natural is begin return n; end;
  end protected body;
  function twice(e : element) return string is begin return show(e) & show(e); end;
end package body;
library ieee; use ieee.std_logic_1164.all;
entity tg1 is end;
architecture a of tg1 is
  function img(i : integer) return string is begin return "<" & integer'image(i) & ">"; end;
  function img(v : std_logic_vector) return string is begin return to_string(v); end;
  package int_stack is new work.stack_pkg generic map (element => integer, show => img);
  package slv_stack is new work.stack_pkg generic map (element => std_logic_vector(3 downto 0), depth => 2, show => img);
  shared variable si : int_stack.stack;
  shared variable sv : slv_stack.stack;
begin
  process
    variable x : integer;
  begin
    si.push(3); si.push(7); report integer'image(si.count); x := si.pop; report integer'image(x) & " " & integer'image(si.pop);
    report int_stack.twice(5);
    sv.push("1010"); sv.push("0011"); report to_string(sv.pop) & " " & to_string(sv.pop) & " " & slv_stack.twice("1100");
    wait;
  end process;
end;

package sb_generic is
  generic (
    type expected_t; type actual_t;
    function match(a : actual_t; e : expected_t) return boolean;
    function exp_image(e : expected_t) return string;
    function act_image(a : actual_t) return string is <>;
    procedure note(s : string) is <>;
    function "<"(l, r : expected_t) return boolean is <>
  );
  type entry is record value : expected_t; tag : natural; end record;
  type fifo is array (0 to 3) of entry;
  type sb is protected
    procedure push(e : expected_t);
    procedure check(a : actual_t);
    impure function errors return natural;
    impure function biggest return expected_t;
  end protected;
  function describe(e : entry) return string;
end package;
package body sb_generic is
  function describe(e : entry) return string is
  begin return exp_image(e.value) & "#" & integer'image(e.tag); end;
  type sb is protected body
    variable q : fifo; variable head, tail, errs : natural := 0;
    procedure push(e : expected_t) is
    begin q(tail).value := e; q(tail).tag := tail; tail := tail + 1; end;
    procedure check(a : actual_t) is
    begin
      if match(a, q(head).value) then note("ok " & act_image(a) & " " & describe(q(head)));
      else note("bad " & act_image(a) & " /= " & exp_image(q(head).value)); errs := errs + 1; end if;
      head := head + 1;
    end;
    impure function errors return natural is begin return errs; end;
    impure function biggest return expected_t is
      variable b : expected_t := q(0).value;
    begin
      for i in 1 to tail - 1 loop if b < q(i).value then b := q(i).value; end if; end loop;
      return b;
    end;
  end protected body;
end package body;

library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
package helpers is
  procedure note(s : string);
  function act_image(a : integer) return string;
  function act_image(a : std_logic_vector) return string;
  type pair is record a, b : integer; end record;
  function pair_match(a : integer; e : pair) return boolean;
  function pair_image(e : pair) return string;
  function "<"(l, r : pair) return boolean;
end package;
package body helpers is
  procedure note(s : string) is begin report s; end;
  function act_image(a : integer) return string is begin return "i" & integer'image(a); end;
  function act_image(a : std_logic_vector) return string is begin return "v" & to_hstring(a); end;
  function pair_match(a : integer; e : pair) return boolean is begin return a = e.a + e.b; end;
  function pair_image(e : pair) return string is begin return "(" & integer'image(e.a) & "," & integer'image(e.b) & ")"; end;
  function "<"(l, r : pair) return boolean is begin return l.a + l.b < r.a + r.b; end;
end package body;

library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all; use work.helpers.all;
package sb_slv is new work.sb_generic generic map (
  expected_t => std_logic_vector(7 downto 0), actual_t => std_logic_vector(7 downto 0),
  match => std_match, exp_image => to_hstring);
use work.helpers.all;
package sb_pair is new work.sb_generic generic map (
  expected_t => pair, actual_t => integer, match => pair_match, exp_image => pair_image);

library ieee; use ieee.std_logic_1164.all; use work.helpers.all;
entity sb1 is end;
architecture a of sb1 is
  shared variable s : work.sb_slv.sb;
  shared variable p : work.sb_pair.sb;
begin
  process
    variable e : work.sb_pair.entry;
  begin
    s.push(x"3C"); s.push(x"F0"); s.push(x"11");
    s.check("0011--00"); s.check(x"F1"); s.check(x"11");
    report integer'image(s.errors) & " " & to_hstring(s.biggest);
    p.push((1, 2)); p.push((5, 6)); p.push((2, 2));
    p.check(3); p.check(12);
    report integer'image(p.errors) & " " & pair_image(p.biggest);
    e := ((7, 8), 4); report work.sb_pair.describe(e);
    wait;
  end process;
end;
