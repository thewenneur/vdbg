-- A name that has no value, used as one: an error of the load that says so.
entity nv1 is
end entity;

architecture a of nv1 is
  type color is (red, green);
  signal s : integer;
begin
  lbl : s <= 1;

  process
    variable v : integer;
  begin
    v := lbl;
    wait;
  end process;
end architecture;
