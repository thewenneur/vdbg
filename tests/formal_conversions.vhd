-- Conversions on the formal of a port map: a function, a type, both ways on an inout port.
entity fc_inner is
  port (
    q  : out integer;
    r  : out natural;
    io : inout integer;
    d  : in integer);
end entity;

architecture a of fc_inner is
begin
  q <= d + 1 after 1 ns;
  r <= d * 2 after 1 ns;
  process
  begin
    wait for 2 ns;
    report "inside: io = " & integer'image(io) & ", d = " & integer'image(d);
    io <= 5;
    wait for 2 ns;
    report "inside: io = " & integer'image(io);
    wait;
  end process;
end architecture;

entity fc1 is
end entity;

architecture a of fc1 is
  type small is range 0 to 100;
  function is_odd (v : integer) return boolean is
  begin
    return v mod 2 = 1;
  end function;
  function to_int (b : boolean) return integer is
  begin
    if b then return 1; else return 0; end if;
  end function;
  signal odd : boolean;
  signal twice : small;
  signal both : boolean := true;
  signal d : integer := 3;
begin
  u : entity work.fc_inner
    port map (
      is_odd(q)  => odd,
      small(r)   => twice,
      is_odd(io) => to_int(both),
      d          => d);

  process
  begin
    wait for 3 ns;
    report "odd = " & boolean'image(odd) & ", twice = " & small'image(twice)
      & ", both = " & boolean'image(both);
    d <= 4;
    wait for 3 ns;
    report "odd = " & boolean'image(odd) & ", twice = " & small'image(twice)
      & ", both = " & boolean'image(both);
    wait;
  end process;
end architecture;
