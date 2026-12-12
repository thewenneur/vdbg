library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity cell is
  port (clk, rst : in std_logic; d : in unsigned(7 downto 0); q : out unsigned(7 downto 0));
end entity;
architecture rtl of cell is
  signal r, n : unsigned(7 downto 0);
begin
  n <= d + 1 when d(0) = '0' else d xor x"5A";
  process (clk)
  begin
    if rising_edge(clk) then
      if rst = '1' then
        r <= (others => '0');
      else
        r <= n;
      end if;
    end if;
  end process;
  q <= r;
end architecture;

library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity many is
  generic (N : positive := 300);
end entity;
architecture tb of many is
  type chain_t is array (0 to N) of unsigned(7 downto 0);
  signal chain : chain_t;
  signal clk : std_logic := '0';
  signal rst : std_logic := '1';
begin
  process
  begin
    for i in 1 to 120 loop
      wait for 5 ns;
      clk <= not clk;
    end loop;
    wait;
  end process;
  rst <= '0' after 12 ns;
  chain(0) <= chain(N) + 3;
  process
  begin
    for i in 1 to 5 loop
      wait for 97 ns;
      report "last = " & integer'image(to_integer(chain(N))) & ", first = " & integer'image(to_integer(chain(0)))
        & ", middle = " & integer'image(to_integer(chain(N / 2)));
    end loop;
    wait;
  end process;
  g : for i in 0 to N - 1 generate
    c : entity work.cell port map (clk => clk, rst => rst, d => chain(i), q => chain(i + 1));
  end generate;
end architecture;
