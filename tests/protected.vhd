package ppk is
  type cnt is protected
    procedure inc(k : integer := 1);
    impure function get return integer;
    procedure reset;
  end protected;
  shared variable total : cnt;
  shared variable plain : integer := 7;
  procedure bump(variable c : inout cnt; k : integer);
end;
package body ppk is
  type cnt is protected body
    variable n : integer := 10;
    variable calls : natural := 0;
    procedure inc(k : integer := 1) is begin n := n + k; calls := calls + 1; end;
    impure function get return integer is begin return n * 100 + calls; end;
    procedure reset is begin n := 0; inc(0); end;
  end protected body;
  procedure bump(variable c : inout cnt; k : integer) is begin c.inc(k); end;
end;
use work.ppk.all;
entity prot2 is end;
architecture a of prot2 is
  shared variable mine : cnt;
  signal go : bit;
begin
  p1 : process
    variable loc : cnt;
  begin
    total.inc; total.inc(5); mine.inc(2); loc.reset; loc.inc(3);
    plain := plain + 1;
    bump(mine, 4); bump(loc, 1);
    go <= '1';
    report integer'image(total.get) & " " & integer'image(mine.get) & " " & integer'image(loc.get);
    wait;
  end process;
  p2 : process begin
    wait on go;
    total.inc(100);
    report integer'image(total.get) & " " & integer'image(mine.get) & " " & integer'image(plain);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
entity shared1 is end;
architecture a of shared1 is
type cnt is protected procedure inc; impure function get return integer; end protected; type cnt is protected body variable n : integer := 0; procedure inc is begin n := n + 1; end; impure function get return integer is begin return n; end; end protected body; shared variable c : cnt;
begin
  process
begin c.inc; c.inc; report integer'image(c.get);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
entity acc1 is end;
architecture a of acc1 is
type node; type ptr is access node; type node is record v : integer; nx : ptr; end record;
begin
  process
variable h, t : ptr; variable s : integer := 0; begin for i in 1 to 3 loop t := new node'(i, h); h := t; end loop; while t /= null loop s := s + t.v; t := t.nx; end loop; report integer'image(s); deallocate(h);
    wait;
  end process;
end;
library ieee; use ieee.std_logic_1164.all;
entity acc2 is end;
architecture a of acc2 is
  type sp is access string;
  type ip is access integer;
  type iv is array (natural range <>) of integer;
  type ivp is access iv;
  type rec is record name : sp; val : ip; end record;
  type rp is access rec;
  type slv4p is access std_logic_vector(3 downto 0);
  procedure append(variable s : inout sp; c : character) is
    variable n : sp;
  begin
    if s = null then s := new string'(1 => c);
    else n := new string'(s.all & c); deallocate(s); s := n; end if;
  end;
  procedure total(variable v : in ivp; t : out integer) is begin t := 0;
    for i in v'range loop t := t + v(i); end loop;
  end;
begin
  process
    variable s, s2 : sp; variable i : ip; variable v : ivp; variable r : rp; variable q : slv4p;
    variable n : natural := 4; variable tt : integer;
  begin
    append(s, 'a'); append(s, 'b'); append(s, 'c');
    report s.all & " " & integer'image(s'length) & " " & s(2 to 3) & s(1);
    i := new integer'(41); i.all := i.all + 1;
    v := new iv(1 to n); v(1) := 5; v(3) := 0; v(4) := 6; v.all(2) := 1;
    total(v, tt); report integer'image(i.all) & " " & integer'image(tt) & " " & integer'image(v'length) & integer'image(v'right);
    r := new rec; r.name := new string'("bob"); r.val := i;
    r.val.all := 7;
    report r.name.all & integer'image(i.all) & boolean'image(r.val = i) & boolean'image(s2 = null) & boolean'image(r /= null);
    q := new std_logic_vector(3 downto 0); q.all := "1010"; q(0) := '1';
    report to_string(q.all) & std_logic'image(q(3));
    s2 := s; deallocate(i); report boolean'image(i = null) & s2.all;
    s := new string(1 to 2); s.all := "xy"; s(1) := 'z'; report s.all;
    report integer'image(s2'length + s.all'length);
    wait;
  end process;
end;
package qpk is
  type queue is protected
    procedure push(v : integer);
    impure function pop return integer;
    impure function count return natural;
    procedure name(s : string);
    impure function name return string;
  end protected;
end;
package body qpk is
  type queue is protected body
    type item; type link is access item;
    type item is record v : integer; nx : link; end record;
    type text is access string;
    variable head, tail : link; variable n : natural := 0; variable lbl : text;
    procedure push(v : integer) is variable e : link; begin
      e := new item'(v, null);
      if tail = null then head := e; else tail.nx := e; end if;
      tail := e; n := n + 1;
    end;
    impure function pop return integer is variable e : link; variable v : integer; begin
      assert head /= null report "empty" severity failure;
      e := head; v := e.v; head := e.nx;
      if head = null then tail := null; end if;
      deallocate(e); n := n - 1; return v;
    end;
    impure function count return natural is begin return n; end;
    procedure name(s : string) is begin deallocate(lbl); lbl := new string'(s); end;
    impure function name return string is begin
      if lbl = null then return "?"; end if; return lbl.all;
    end;
  end protected body;
end;
use work.qpk.all;
entity queue1 is end;
architecture a of queue1 is
  shared variable sq : queue;
  signal clk : bit;
begin
  clk <= not clk after 5 ns;
  process (clk) variable k : integer := 0; begin
    if clk = '1' then sq.push(k); sq.push(k * 10); k := k + 1; end if;
  end process;
  process variable lq : queue; begin
    report sq.name & lq.name; sq.name("shared"); lq.name("mine"); lq.name("local");
    wait for 22 ns;
    while sq.count > 1 loop lq.push(sq.pop + sq.pop); end loop;
    report sq.name & " " & integer'image(sq.count) & " " & lq.name & " " & integer'image(lq.count);
    report integer'image(lq.pop) & integer'image(lq.pop) & " " & integer'image(lq.count);
    wait;
  end process;
end;
