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
