-- Loops and generates over an enumeration: the parameter is of that type. Arrays of
-- integers in order. A component without an entity stays empty.
entity el1 is
end entity;

architecture a of el1 is
  type st is (idle, run, done);
  type cnt is array (st) of integer;
  type ints is array (natural range <>) of integer;
  signal c : cnt := (1, 2, 3);
  component missing
  end component;
begin
  u : missing;

  g : for s in st generate
    process
    begin
      report "gen " & st'image(s) & " " & integer'image(c(s));
      wait;
    end process;
  end generate;

  process
    variable n : integer := 0;
    variable x : ints(0 to 2) := (1, 2, 3);
    variable y : ints(0 to 1) := (1, 3);
  begin
    wait for 1 ns;
    for s in st loop
      if s /= run then
        n := n + c(s);
      end if;
      report st'image(s) & " " & integer'image(st'pos(s));
    end loop;
    for ch in 'a' to 'c' loop
      report "ch " & ch & character'image(ch);
    end loop;
    for s in c'range loop
      report st'image(s);
    end loop;
    for s in st range run to done loop
      report "sub " & st'image(s);
    end loop;
    report integer'image(n) & " " & boolean'image('A' /= 'a')
      & " " & boolean'image(x < y) & boolean'image(x >= y) & boolean'image(y(0 to 0) < x);
    wait;
  end process;
end architecture;
