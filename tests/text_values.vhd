-- Texts of the packages as values, and aggregates sized by a range. Checked against
-- GHDL 4.1 (--std=08).
-- tv1: `(x'range => v)` as an actual of an unconstrained parameter.
library ieee; use ieee.std_logic_1164.all;
entity tv1 is generic (I : std_logic_vector := ""); end;
architecture a of tv1 is
  function pick(c : boolean; x, y : std_logic_vector) return std_logic_vector is
  begin if c then return x; else return y; end if; end;
  signal t : std_logic_vector(5 downto 0);
  signal p : std_logic_vector(t'range) := pick(I'length > 0, I, (t'range => '1'));
begin
  process begin report to_string(p) & integer'image(p'left); wait; end process;
end;
-- tv2: `to_string` returned by a function, as an initial value and as an actual.
use std.textio.all;
entity tv2 is end;
architecture a of tv2 is
  function fmt(i : integer) return string is
  begin
    if i = integer'high then return "integer'high"; else return std.standard.to_string(i); end if;
  end;
  procedure say(m : string) is begin report m & integer'image(m'length); end;
  function len(m : string) return integer is begin return m'length; end;
begin
  process
    variable l : line; variable s : string(1 to 2) := fmt(42);
    constant c : string := fmt(123);
  begin
    write(l, fmt(4)); report l.all & s & c;
    say(fmt(77)); report integer'image(len(fmt(1000)));
    say("x" & fmt(5));
    wait;
  end process;
end;
