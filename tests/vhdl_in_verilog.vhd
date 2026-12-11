-- An entity that a Verilog testbench instantiates: see vhdl_in_verilog.v.
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

entity up_counter is
  generic (
    WIDTH : positive := 4;
    STEP  : natural  := 1
  );
  port (
    clk   : in  std_logic;
    rst   : in  std_logic;
    load  : in  std_logic_vector;
    count : out std_logic_vector(WIDTH - 1 downto 0);
    wrap  : out std_logic
  );
end entity;

architecture rtl of up_counter is
  signal value : unsigned(WIDTH - 1 downto 0) := (others => '0');
begin
  process (clk)
  begin
    if rising_edge(clk) then
      if rst = '1' then
        value <= unsigned(load(WIDTH - 1 downto 0));
      else
        value <= value + STEP;
      end if;
    end if;
  end process;

  count <= std_logic_vector(value);
  wrap  <= '1' when value = 0 else '0';
end architecture;
