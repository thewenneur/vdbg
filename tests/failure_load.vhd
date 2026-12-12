entity ftop is generic (W : integer := 0); end;
architecture a of ftop is
  function check(x : integer) return integer is begin
    assert x > 0 report "W must be positive" severity failure;
    return x;
  end;
  constant C : integer := check(W);
begin
  assert W > 0 report "concurrent" severity error;
  process begin report "running " & integer'image(C); wait; end process;
end;
