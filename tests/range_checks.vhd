-- A value outside of the range of an integer subtype stops the simulation, as in GHDL
-- and ModelSim; values that fit do not.
entity rc1 is end;
architecture a of rc1 is
  subtype small is integer range 0 to 9;
  signal s : small := 3;
begin
  process
    variable v : small;
    variable d : integer range 7 downto 2;
    variable n : natural := 4;
    variable i : integer := 10;
    procedure take (x : in small) is
    begin
      report integer'image(x);
    end;
  begin
    v := i - 1;
    d := v - 2;
    s <= i - 10;
    take(v);
    take(small(n));
    wait for 1 ns;
    report integer'image(v) & integer'image(d) & integer'image(s);
    v := i * 20;
    report "not stopped";
    wait;
  end process;
end;

-- An object of a subtype with a range starts from the left bound of that range
-- (GHDL 4.1 starts the subtypes of std_ulogic from 'U').
library ieee;
use ieee.std_logic_1164.all;

entity rc0 is end;
architecture a of rc0 is
  type level is (low, mid, high);
  subtype upper is level range mid to high;
  subtype ratio is real range 0.5 to 1.0;
  type both is record
    l : upper;
    r : ratio;
  end record;
  signal s : upper;
  signal x : X01;
  signal u : UX01;
  signal b : both;
begin
  process
    variable v : upper;
    variable r : ratio;
  begin
    report level'image(s) & level'image(v) & level'image(b.l) & real'image(r) & real'image(b.r);
    report std_logic'image(x) & std_logic'image(u);
    report level'image(upper'low) & level'image(upper'high) & level'image(upper'left);
    wait;
  end process;
end;
