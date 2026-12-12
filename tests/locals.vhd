library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity loc is end entity;
architecture a of loc is
  type ram_t is array (0 to 127) of std_logic_vector(7 downto 0);
  type pair_t is record
    lo, hi : integer;
  end record;
  signal ram : ram_t := (others => x"00");
  function fact (n : natural) return natural is
  begin
    if n < 2 then
      return 1;
    end if;
    return n * fact(n - 1);
  end function;
  function scale (x : integer; by : integer) return integer is
    variable acc : integer;
  begin
    acc := x * by;
    acc := acc + fact(by);
    return acc;
  end function;
  signal start : integer := 3;
begin
  main : process
    variable count : integer := 0;
    variable word : std_logic_vector(7 downto 0) := x"A5";
    variable p : pair_t := (1, 2);
    variable flag : boolean := true;
  begin
    wait for 1 ns;
    count := scale(start, 4);
    p.hi := count;
    ram(5) <= word;
    ram(127) <= x"3C";
    wait for 1 ns;
    report integer'image(count);
    wait;
  end process;
end architecture;
