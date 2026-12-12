library ieee;
use ieee.std_logic_1164.all;
entity deep is end entity;
architecture a of deep is
  function factorial (n : natural) return natural is
  begin
    if n <= 1 then
      return 1;
    end if;
    return n * factorial(n - 1);
  end function;

  -- Two calls of itself, and a value needed after the first.
  function fib (n : natural) return natural is
    variable a : natural;
  begin
    if n < 2 then
      return n;
    end if;
    a := fib(n - 1);
    return a + fib(n - 2);
  end function;

  function gcd (a, b : natural) return natural is
  begin
    if b = 0 then
      return a;
    end if;
    return gcd(b, a mod b);
  end function;

  -- A result that is not a scalar, and a variable that the deeper calls must not change.
  function reversed (v : std_logic_vector(7 downto 0); n : natural) return std_logic_vector is
    variable r : std_logic_vector(7 downto 0) := v;
    variable bit : std_logic;
  begin
    if n >= 4 then
      return r;
    end if;
    bit := r(n);
    r(n) := r(7 - n);
    r(7 - n) := bit;
    r := reversed(r, n + 1);
    return r;
  end function;

  procedure hanoi (n : natural; src, dst, via : character; moves : inout natural) is
  begin
    if n = 0 then
      return;
    end if;
    hanoi(n - 1, src, via, dst, moves);
    moves := moves + 1;
    if n = 3 then
      report "disk 3 from " & src & " to " & dst & " at move " & integer'image(moves);
    end if;
    hanoi(n - 1, via, dst, src, moves);
  end procedure;

  function even (n : natural) return boolean;
  function odd (n : natural) return boolean is
  begin
    if n = 0 then
      return false;
    end if;
    return even(n - 1);
  end function;
  function even (n : natural) return boolean is
  begin
    if n = 0 then
      return true;
    end if;
    return odd(n - 1);
  end function;

  signal count : natural := 3;
  signal seen  : natural := 0;
begin
  process
    variable n, moves : natural;
    variable v : std_logic_vector(7 downto 0);
  begin
    wait for 1 ns;
    for i in 1 to 3 loop
      n := 4 * i;
      report "factorial(" & integer'image(n) & ") = " & integer'image(factorial(n))
        & ", fib = " & integer'image(fib(n)) & ", gcd = " & integer'image(gcd(n * 6, 16 + n));
    end loop;
    v := "11010010";
    v := reversed(v, n - 12);
    report "reversed: " & std_logic'image(v(7)) & std_logic'image(v(6)) & std_logic'image(v(1)) & std_logic'image(v(0));
    moves := 0;
    n := 5;
    hanoi(n, 'A', 'C', 'B', moves);
    report "hanoi: " & integer'image(moves) & " moves";
    report "even(" & integer'image(n) & "): " & boolean'image(even(n)) & ", odd: " & boolean'image(odd(n));
    count <= count + 2;
    wait for 1 ns;
    report "factorial of a signal: " & integer'image(factorial(count));
    wait;
  end process;

  -- In another process, at the same time.
  seen <= fib(count) after 300 ps;
  process (seen)
  begin
    report "fib(count) = " & integer'image(seen);
  end process;
end architecture;
