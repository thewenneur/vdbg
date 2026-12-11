library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

entity mix_tb is
end entity;

architecture sim of mix_tb is
  component acc is
    generic (WIDTH : integer := 8; STEP : integer := 1);
    port (clk, rst : in std_logic; din : in std_logic_vector(WIDTH-1 downto 0);
          sum : out std_logic_vector(WIDTH-1 downto 0); odd : out std_logic);
  end component;
  signal clk : std_logic := '0';
  signal rst : std_logic := '1';
  signal din, sum : std_logic_vector(7 downto 0) := (others => '0');
  signal odd : std_logic;
begin
  clk <= not clk after 5 ns;
  u : acc generic map (WIDTH => 8, STEP => 2) port map (clk => clk, rst => rst, din => din, sum => sum, odd => odd);
  process
  begin
    wait for 12 ns;
    rst <= '0';
    din <= x"03";
    for i in 1 to 4 loop
      wait until rising_edge(clk);
      wait for 1 ns;
      report "sum = " & integer'image(to_integer(unsigned(sum))) & " odd = " & std_logic'image(odd);
    end loop;
    std.env.finish;
  end process;
end architecture;
