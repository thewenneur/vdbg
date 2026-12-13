-- A line of std.textio is a pointer to a string; aggregates over x'range; the text
-- input and output of the fixed and float packages. Checked against GHDL 4.1.
library ieee; use ieee.std_logic_1164.all; use std.textio.all;
entity ln1 is end;
architecture a of ln1 is
  function count(s : string; c : character) return natural is
    variable n : natural := 0;
  begin
    for i in s'range loop if s(i) = c then n := n + 1; end if; end loop;
    return n;
  end;
begin
  process
    variable l, m : line; variable c : character; variable ok : boolean; variable i : integer;
    variable s : string(1 to 3);
  begin
    report boolean'image(l = null);
    l := new string'("hello world 42");
    report l.all & "|" & integer'image(l'length) & " " & integer'image(l.all'length) & " " & l(l'left) & l(l'right) & " " & integer'image(count(l.all, 'o'));
    read(l, s); report s & "|" & l.all & "|" & integer'image(l'length);
    read(l, c, ok); read(l, c); report c & boolean'image(ok) & " " & integer'image(l'length);
    while l /= null and l.all'length /= 0 and l(l'left) /= '4' loop read(l, c); end loop;
    read(l, i); report integer'image(i) & " " & integer'image(l'length) & boolean'image(l = null);
    write(l, string'("abc")); write(l, 7); m := l; report m.all & integer'image(m'length);
    l := new string'(m.all & "!"); report l.all;
    deallocate(l); report boolean'image(l = null);
    write(l, std_logic'('1')); write(l, bit_vector'("1010"), right, 6); report l.all;
    writeline(output, l); report integer'image(l'length);
    wait;
  end process;
end;

library ieee; use ieee.std_logic_1164.all;
entity ag1 is end;
architecture a of ag1 is
  procedure p(v : out std_ulogic_vector) is
    variable m : std_ulogic_vector(v'range);
  begin
    m := (m'range => '1'); v := (v'range => 'U'); v(v'low) := m(m'low);
  end;
begin
  process
    variable x : std_ulogic_vector(3 downto 0); variable y : std_ulogic_vector(1 to 3);
  begin
    p(x); report to_string(x); y := (y'range => 'Z'); report to_string(y);
    wait;
  end process;
end;

library ieee; use ieee.std_logic_1164.all; use std.textio.all; use ieee.fixed_pkg.all; use ieee.float_pkg.all;
entity ft1 is end;
architecture a of ft1 is
begin
  process
    variable l : line; variable ok : boolean;
    variable y : sfixed(3 downto -4); variable u : ufixed(3 downto -4); variable f : float32;
  begin
    y := from_string("0011.0100", y); report to_string(y);
    u := from_hstring("A.8", u); report to_string(u);
    u := from_ostring("12.4", u); report to_string(u);
    l := new string'("1010.0101 0110.1000 zz");
    read(l, y); read(l, u, ok); report to_string(y) & " " & to_string(u) & boolean'image(ok);
    read(l, u, ok); report boolean'image(ok);
    deallocate(l);
    write(l, y); write(l, string'(" ")); hwrite(l, u); write(l, string'(" ")); owrite(l, y); report l.all;
    deallocate(l);
    f := to_float(-6.5); write(l, f); report l.all;
    f := from_string("0:10000001:01000000000000000000000", f); report to_hstring(f);
    wait;
  end process;
end;
