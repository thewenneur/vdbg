-- Ways of writing that OSVVM uses: each top prints what GHDL prints.
library ieee;
use ieee.math_real.all;
use std.textio.all;

package ways_pk is
  type dist is (none, uniform, normal);
  type options is (opt_default, false, true);
  file log_file : text;
  type flag is protected
    procedure set;
    impure function get return boolean;
  end protected;
  procedure open_log(name : string);
  procedure writeline(variable l : inout line);
  procedure put(s : string);
  alias say is put [string];
  function pick(d : dist) return integer;
  function show(when_zero : boolean; mode : options := opt_default) return string;
  function show(when_zero : boolean; mode : options; extra : integer) return string;
  procedure tree(prefix : string; depth : integer; variable total : inout integer);
  function unit_of(t : time) return string;
end package;

package body ways_pk is
  type flag is protected body
    variable on_v : boolean := false;
    procedure set is
    begin
      on_v := true;
    end procedure;
    impure function get return boolean is
    begin
      return on_v;
    end function;
  end protected body;
  shared variable opened : flag;

  procedure open_log(name : string) is
  begin
    file_open(log_file, name, write_mode);
    opened.set;
  end procedure;

  -- A procedure of the design with the name of one of textio.
  procedure writeline(variable l : inout line) is
  begin
    if opened.get then
      tee(log_file, l);
    else
      writeline(output, l);
    end if;
  end procedure;

  procedure put(s : string) is
    variable l : line;
  begin
    write(l, s);
    writeline(l);
  end procedure;

  function pick(d : dist) return integer is
  begin
    case d is
      when uniform => return 1;
      when normal  => return 2;
      when others  => return 0;
    end case;
  end function;

  function show(when_zero : boolean; mode : options := opt_default) return string is
  begin
    return boolean'image(when_zero) & " " & options'image(mode);
  end function;

  function show(when_zero : boolean; mode : options; extra : integer) return string is
  begin
    return show(when_zero, mode) & " " & integer'image(extra);
  end function;

  -- Calls itself with a longer prefix and a greater depth each time.
  procedure tree(prefix : string; depth : integer; variable total : inout integer) is
    variable l : line;
  begin
    if depth > 6 then
      return;
    end if;
    total := total + prefix'length;
    write(l, prefix & "node " & integer'image(depth));
    writeline(l);
    tree(prefix & "  ", depth + 1, total);
  end procedure;

  -- A text function that calls itself.
  function unit_of(t : time) return string is
  begin
    if t = 1 ns then
      return " ns";
    elsif t = 1 ps then
      return " ps";
    else
      return unit_of(1 ns);
    end if;
  end function;
end package body;

library ieee;
use ieee.math_real.all;
use std.textio.all;
use work.ways_pk.all;

entity ways_tb is end;
architecture test of ways_tb is
begin
  main : process
    variable l : line;
    variable seed : integer;
    variable total : integer := 0;
    variable b : boolean := true;
    variable t : time := 1234 ps;
  begin
    say("alias of a procedure");
    put(justify("7", right, 4) & "|" & justify("ab", left, 4) & "|");
    put(show(when_zero => true) & ", " & show(b, mode => true) & ", " & show(false, false, 3));
    put("pick " & integer'image(pick(uniform)) & integer'image(pick(normal)));
    seed := 3 when b else 4;
    seed := seed + 10 when seed > 3 else seed + 20;
    put("seed " & integer'image(seed));
    put("mod " & integer'image((t mod 1 ns) / 1 ps) & " rem " & integer'image((t rem 100 ps) / 1 ps));
    put("limit " & time'image(std.env.resolution_limit));
    put("pad" & (1 to 3 => '.') & "end");
    put("unit" & unit_of(1 ns) & unit_of(1 ps) & unit_of(1 us));
    put("name " & seed'instance_name);
    tree("", 1, total);
    put("total " & integer'image(total));
    write(output, "open" & ' ' & '"');
    write(output, "line" & '"' & LF & LF & "next" & LF);
    write(output, LF & LF);
    write(l, string'("end of line"));
    writeline(output, l);
    open_log("ways_log.txt");
    put("to the file and the transcript");
    file_close(log_file);
    wait;
  end process;
end;
package pk is
  type rec is record
    n : integer;
    name : integer;
  end record;
  type arr is array (integer range <>) of rec;
  type arr_p is access arr;
  procedure alert(msg : string);
  procedure set(v : integer);
  impure function get return integer;
end package;

package body pk is
  type st is protected
    procedure alert(msg : string);
    procedure set(v : integer);
    impure function get return integer;
  end protected;
  type st is protected body
    variable p : arr_p;
    variable count : integer := 0;
    impure function verify(id : integer) return integer is
    begin
      if id < 0 then
        alert("bad id");
        return 0;
      end if;
      return id;
    end function;
    procedure alert(msg : string) is
      variable i : integer;
    begin
      i := verify(count);
      report "alert " & msg & " " & integer'image(i);
    end procedure;
    procedure init(n : integer) is
    begin
      if count /= 0 then
        alert("twice");
        return;
      end if;
      p := new arr(0 to n);
      count := n;
    end procedure;
    impure function init return boolean is
    begin
      init(3);
      return true;
    end function;
    constant made : boolean := init;
    procedure set(v : integer) is
    begin
      p(1).n := v;
    end procedure;
    impure function get return integer is
    begin
      return p(1).n + count;
    end function;
  end protected body;
  shared variable s : st;
  procedure alert(msg : string) is
  begin
    s.alert(msg);
  end procedure;
  procedure set(v : integer) is
  begin
    s.set(v);
  end procedure;
  impure function get return integer is
  begin
    return s.get;
  end function;
end package body;

use work.pk.all;
entity pv1 is end;
architecture a of pv1 is
begin
  process
  begin
    set(5);
    report integer'image(get);
    alert("hello");
    wait;
  end process;
end;
package lp is
  type list is protected
    procedure add(a : integer);
    procedure add(a : integer_vector; lo, hi : integer);
    impure function count return integer;
  end protected;
end package;
package body lp is
  type list is protected body
    variable n : integer := 0;
    procedure add(a : integer) is
    begin
      n := n + a;
    end procedure;
    procedure add(a : integer_vector; lo, hi : integer) is
    begin
      for i in a'range loop
        if a(i) >= lo and a(i) <= hi then
          add(a(i));
        end if;
      end loop;
    end procedure;
    impure function count return integer is
    begin
      return n;
    end function;
  end protected body;
end package body;

use work.lp.all;
package rp is
  type rnd is protected
    impure function pick(lo, hi : integer; ex : integer_vector) return integer;
  end protected;
end package;
package body rp is
  type rnd is protected body
    impure function pick(lo, hi : integer; ex : integer_vector) return integer is
      variable l : list;
    begin
      l.add(ex, lo, hi);
      return l.count;
    end function;
  end protected body;
end package body;

use work.rp.all;
entity lv1 is end;
architecture a of lv1 is
  shared variable r : rnd;
begin
  process
  begin
    report integer'image(r.pick(0, 10, (1, 2, 30)));
    report integer'image(r.pick(0, 10, (4, 5, 6)));
    wait;
  end process;
end;
use work.lp.all;
entity lv2 is end;
architecture a of lv2 is
  impure function pick(lo, hi : integer; ex : integer_vector) return integer is
    variable l : list;
  begin
    l.add(ex, lo, hi);
    return l.count;
  end function;
begin
  process
    variable m : list;
  begin
    m.add(7);
    report integer'image(m.count);
    report integer'image(pick(0, 10, (1, 2, 30)));
    report integer'image(pick(0, 10, (4, 5, 6)));
    wait;
  end process;
end;
