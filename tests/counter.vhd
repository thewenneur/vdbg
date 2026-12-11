library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

entity counter is
  generic (WIDTH : positive := 8);
  port (
    clk   : in  std_logic;
    rst   : in  std_logic;
    en    : in  std_logic;
    count : out std_logic_vector(WIDTH - 1 downto 0)
  );
end entity;

architecture rtl of counter is
  signal cnt : unsigned(WIDTH - 1 downto 0) := (others => '0');
begin
  process (clk)
  begin
    if rising_edge(clk) then
      if rst = '1' then
        cnt <= (others => '0');
      elsif en = '1' then
        cnt <= cnt + 1;
      end if;
    end if;
  end process;
  count <= std_logic_vector(cnt);
end architecture;

library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

entity counter_tb is
end entity;

architecture sim of counter_tb is
  constant PERIOD : time := 10 ns;
  signal clk   : std_logic := '0';
  signal rst   : std_logic := '1';
  signal en    : std_logic := '0';
  signal count : std_logic_vector(3 downto 0);
  signal done  : boolean := false;
begin
  clk <= not clk after PERIOD / 2 when not done else '0';

  dut : entity work.counter
    generic map (WIDTH => 4)
    port map (clk => clk, rst => rst, en => en, count => count);

  stim : process
  begin
    wait for 2 * PERIOD;
    rst <= '0';
    en  <= '1';
    for i in 1 to 20 loop
      wait until rising_edge(clk);
    end loop;
    wait for 1 ns;
    assert unsigned(count) = 4 report "wrap failed: " & integer'image(to_integer(unsigned(count))) severity error;
    report "count = " & integer'image(to_integer(unsigned(count)));
    done <= true;
    wait;
  end process;
end architecture;
