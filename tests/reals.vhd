library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;
entity r is end;
architecture a of r is
  signal x : real := 0.5;
  signal s : signed(7 downto 0) := to_signed(-3, 8);
  type rec is record g : real; n : integer; end record;
  signal q : rec := (1.25, 4);
begin
  process begin
    wait for 1 ns; x <= x * 3.0; q.g <= -2.0e10; s <= s - 1;
    wait for 1 ns; report real'image(x); wait;
  end process;
end;
