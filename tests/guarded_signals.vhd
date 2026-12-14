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
