-- The same unit names in two libraries: each design takes those of its own.
entity ln_sub is end;
architecture a of ln_sub is
begin
  process begin report "sub of library b"; wait; end process;
end;
entity ln_top is end;
architecture a of ln_top is
  component ln_sub is end component;
begin
  u : ln_sub;
end;
configuration ln_cfg of ln_top is for a end for; end;
