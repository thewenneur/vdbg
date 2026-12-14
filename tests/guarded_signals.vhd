-- Guarded signals: `bus` and `register`, `null` transactions, disconnection
-- specifications, a guard that is a signal of the design.
library ieee;
use ieee.std_logic_1164.all;

entity gs1 is end;
architecture a of gs1 is
  type level is ('0', '1', 'Z');
  type levels is array (natural range <>) of level;
  function wired (s : levels) return level is
    variable r : level := 'Z';
  begin
    for i in s'range loop
      if s(i) /= 'Z' then
        r := s(i);
      end if;
    end loop;
    return r;
  end;
  subtype wire is wired level;
  signal b : wire bus;
  signal r : wire register := '0';
  signal l : std_logic bus;
  signal en1, en2 : boolean := false;
  signal guard : boolean := false;
  signal g : wire bus;
  disconnect b : wire after 2 ns;
begin
  one : block (en1)
  begin
    b <= guarded '1';
    r <= guarded '1';
    l <= guarded '1';
  end block;
  two : block (en2)
  begin
    b <= guarded '0' after 1 ns;
    l <= guarded '0';
  end block;
  g <= guarded '1';

  process
  begin
    g <= '0';
    wait for 1 ns;
    g <= null after 3 ns;
    wait;
  end process;

  process
    procedure show (what : string) is
    begin
      report what & ": b=" & level'image(b) & " r=" & level'image(r) & " l="
        & std_logic'image(l) & " g=" & level'image(g);
    end;
  begin
    wait for 1 ns;
    show("nothing drives");
    en1 <= true;
    wait for 5 ns;
    show("one drives");
    en2 <= true;
    wait for 5 ns;
    show("both drive");
    en1 <= false;
    wait for 1 ns;
    show("one leaves, 1 ns");
    wait for 4 ns;
    show("one left");
    en2 <= false;
    guard <= true;
    wait for 5 ns;
    show("none, guard on");
    guard <= false;
    wait for 5 ns;
    show("guard off");
    wait;
  end process;
end;

-- A resolution function for a record and for an array taken as one value.
entity gs2 is end;
architecture a of gs2 is
  type pair is record
    n : integer;
    ok : boolean;
  end record;
  type pairs is array (natural range <>) of pair;
  function sum (s : pairs) return pair is
    variable r : pair := (0, true);
  begin
    for i in s'range loop
      r.n := r.n + s(i).n;
      r.ok := r.ok and s(i).ok;
    end loop;
    return r;
  end;
  subtype total is sum pair;
  subtype word is bit_vector(3 downto 0);
  type words is array (natural range <>) of word;
  function any (s : words) return word is
    variable r : word := "0000";
  begin
    for i in s'range loop
      r := r or s(i);
    end loop;
    return r;
  end;
  subtype wired is any word;
  signal t : total := (5, true);
  signal w : wired;
begin
  t <= (1, true) after 1 ns, (10, false) after 3 ns;
  t <= (2, true) after 2 ns;
  w <= "0001", "0100" after 2 ns;
  w <= "1000" after 1 ns;
  process
  begin
    for i in 1 to 4 loop
      report integer'image(t.n) & " " & boolean'image(t.ok) & " " & integer'image(w'length)
        & bit'image(w(3)) & bit'image(w(2)) & bit'image(w(0));
      wait for 1 ns;
    end loop;
    wait;
  end process;
end;

-- A composite resolved as one value, driven element by element.
entity gs3 is end;
architecture a of gs3 is
  type arrbit is array (1 to 3) of bit;
  type comp_vect is array (positive range <>) of arrbit;
  function f(bb : comp_vect) return arrbit is
    variable r : arrbit := "000";
  begin
    for i in bb'range loop
      for j in 1 to 3 loop
        r(j) := r(j) or bb(i)(j);
      end loop;
    end loop;
    return r;
  end;
  signal x : f arrbit;
  signal p : bit := '1';
  signal q, r : bit := '0';
begin
  process (p, q, r)
  begin
    x(1) <= p; x(2) <= q; x(3) <= r;
  end process;
  x <= "001" after 2 ns;
  process
  begin
    report bit'image(x(1)) & bit'image(x(2)) & bit'image(x(3));
    wait for 1 ns;
    p <= '0'; q <= '1';
    wait for 1 ns;
    report bit'image(x(1)) & bit'image(x(2)) & bit'image(x(3));
    wait for 2 ns;
    report bit'image(x(1)) & bit'image(x(2)) & bit'image(x(3));
    wait;
  end process;
end;
