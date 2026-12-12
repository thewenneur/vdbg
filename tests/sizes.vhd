-- Sizes that depend on a loop variable or on a parameter, yet are known at elaboration.
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity sizes is end entity;
architecture a of sizes is
  constant W : positive := 4;
  constant N : positive := 3;
  signal flat : std_logic_vector(N*W-1 downto 0) := x"A53";
  signal up   : std_logic_vector(0 to N*W-1) := x"C96";

  function log2ceil (arg : natural) return natural is
    variable n : natural := 0;
  begin
    while 2**n < arg loop
      n := n + 1;
    end loop;
    return n;
  end function;

  -- A constant of the function sizes what is declared after it.
  function ones (inp : std_logic_vector) return natural is
    constant stages : natural := log2ceil(inp'length);
    constant width  : natural := 2**stages;
    type sums_t is array (natural range <>) of unsigned(stages downto 0);
    variable padded : std_logic_vector(width - 1 downto 0) := (others => '0');
    variable sums   : sums_t(0 to width - 1);
  begin
    padded(inp'length - 1 downto 0) := inp;
    for i in 0 to width - 1 loop
      sums(i) := (others => '0');
      sums(i)(0) := padded(i);
    end loop;
    for s in 1 to stages loop
      for i in 0 to width / 2**s - 1 loop
        sums(i) := sums(2 * i) + sums(2 * i + 1);
      end loop;
    end loop;
    return to_integer(sums(0));
  end function;
begin
  process
    variable v : std_logic_vector(N*W-1 downto 0);
    variable part : std_logic_vector(W-1 downto 0);
  begin
    wait for 1 ns;
    for i in 0 to N-1 loop
      part := flat((i+1)*W-1 downto i*W);
      report "flat " & integer'image(i) & " = " & integer'image(to_integer(unsigned(part)));
      v((N-i)*W-1 downto (N-1-i)*W) := part;
      part := up(i*W to i*W+W-1);
      report "up " & integer'image(i) & " = " & integer'image(to_integer(unsigned(part)));
      if unsigned(flat(W*(i+1)-1 downto W*i)) /= 0 then
        report "nonzero";
      end if;
    end loop;
    report "v = " & integer'image(to_integer(unsigned(v)));
    report "ones = " & integer'image(ones(flat)) & " " & integer'image(ones("10110")) & " " & integer'image(ones(up & flat & "1"));
    wait;
  end process;
end architecture;
