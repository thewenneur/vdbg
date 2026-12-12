library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
entity dynamic is end entity;
architecture a of dynamic is
  function to_uslv (input : integer; len : integer) return std_logic_vector is
  begin
    return std_logic_vector(to_unsigned(input, len));
  end function;

  function count_ones (v : std_logic_vector) return natural is
    variable n : natural := 0;
  begin
    for i in v'range loop
      if v(i) = '1' then
        n := n + 1;
      end if;
    end loop;
    return n;
  end function;

  function upper (s : string) return string is
    variable r : string(s'range);
  begin
    for i in s'range loop
      if s(i) >= 'a' and s(i) <= 'z' then
        r(i) := character'val(character'pos(s(i)) - 32);
      else
        r(i) := s(i);
      end if;
    end loop;
    return r;
  end function;

  -- Two returns of different lengths.
  function pick (first : boolean; a, b : string) return string is
  begin
    if first then
      return a;
    else
      return b;
    end if;
  end function;

  function trim (s : string) return string is
    variable l : natural := s'left;
    variable r : natural := s'right;
  begin
    while l <= r and s(l) = ' ' loop
      l := l + 1;
    end loop;
    while r >= l and s(r) = ' ' loop
      r := r - 1;
    end loop;
    return s(l to r);
  end function;

  function same (a, b : string) return boolean is
  begin
    return upper(trim(a)) = upper(trim(b));
  end function;

  function zeros (n : natural) return std_logic_vector is
    variable z : std_logic_vector(n - 1 downto 0) := (others => '0');
  begin
    return z;
  end function;

  function len (s : string) return natural is
  begin
    return s'length;
  end function;

  function size_of (v : std_logic_vector) return natural is
  begin
    return v'length;
  end function;

  constant mode : string := "  Auto ";
  signal word : std_logic_vector(15 downto 0) := x"B5C3";
begin
  process
    variable v      : std_logic_vector(15 downto 0) := (others => '0');
    variable lo, hi : natural;
    variable bits   : natural;
    constant text   : string := "hello, world";
    variable first, last : natural;
  begin
    wait for 1 ns;
    -- A slice whose two bounds are variables.
    for width in 1 to 5 loop
      lo := width;
      hi := lo + width - 1;
      report "ones in " & integer'image(hi) & " downto " & integer'image(lo) & " = "
        & integer'image(count_ones(word(hi downto lo)));
    end loop;
    -- A length that a variable gives.
    lo := 0;
    for stage in 1 to 4 loop
      bits := stage;
      hi   := lo + bits - 1;
      v(hi downto lo) := to_uslv(stage, bits);
      lo := hi + 1;
    end loop;
    report "v = " & integer'image(to_integer(unsigned(v)));
    -- A part of a string, by variables.
    first := 1;
    for i in text'range loop
      if text(i) = ',' or i = text'right then
        last := i;
        if text(i) = ',' then
          last := i - 1;
        end if;
        report "word: " & upper(text(first to last)) & " (" & integer'image(last - first + 1) & ")";
        first := i + 2;
      end if;
    end loop;
    -- Lengths that differ from one return to the other, compares, concatenation.
    for i in 0 to 1 loop
      report "pick: [" & pick(i = 0, "one", "three") & "] " & integer'image(len(pick(i = 0, "one", "three")));
    end loop;
    report "trim: [" & trim(mode) & "] and [" & trim("x") & trim("  yz") & "]";
    report "same: " & boolean'image(same(mode, "AUTO")) & " " & boolean'image(same(mode, "AUT"))
      & " " & boolean'image(same("", "  "));
    for n in 1 to 3 loop
      bits := n;
      report "zeros: " & integer'image(size_of(zeros(bits))) & " " & boolean'image(zeros(bits) = "00");
    end loop;
    wait;
  end process;

  -- At elaboration too.
  g : if same(mode, "auto") generate
    assert false report "generated" severity note;
  end generate;
end architecture;
