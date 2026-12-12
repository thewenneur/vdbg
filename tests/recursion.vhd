library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity recursion is end entity;
architecture a of recursion is
  -- A tree of xors: each level halves the vector.
  function parity (v : std_logic_vector) return std_logic is
    constant mid : natural := v'length / 2;
  begin
    if v'length = 1 then
      return v(v'low);
    end if;
    return parity(v(v'high downto v'low + mid)) xor parity(v(v'low + mid - 1 downto v'low));
  end function;

  -- Ends on a constant parameter.
  function factorial (n : natural) return natural is
  begin
    if n <= 1 then
      return 1;
    else
      return n * factorial(n - 1);
    end if;
  end function;

  function ones (v : std_logic_vector) return natural is
    variable n : natural := 0;
  begin
    case v'length is
      when 0 => return 0;
      when 1 =>
        if v(v'low) = '1' then
          n := 1;
        end if;
        return n;
      when others =>
        n := ones(v(v'high downto v'low + v'length / 2));
        return n + ones(v(v'low + v'length / 2 - 1 downto v'low));
    end case;
  end function;

  procedure countdown (n : natural; total : inout natural) is
  begin
    total := total + n;
    if n > 0 then
      countdown(n - 1, total);
    end if;
  end procedure;

  constant depth : natural := factorial(5);
  signal word : std_logic_vector(12 downto 0) := "1011001110001";
begin
  process
    variable t : natural := 0;
  begin
    wait for 1 ns;
    report "factorial(5) = " & integer'image(depth) & ", factorial(10) = " & integer'image(factorial(10));
    report "parity = " & std_logic'image(parity(word)) & " ones = " & integer'image(ones(word));
    word <= word(11 downto 0) & '0';
    wait for 1 ns;
    report "parity = " & std_logic'image(parity(word)) & " ones = " & integer'image(ones(word));
    countdown(4, t);
    report "countdown: " & integer'image(t);
    wait;
  end process;
end architecture;
