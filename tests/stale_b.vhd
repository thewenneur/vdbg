package stale_pk is
  constant second : integer := 2;
end;
use work.stale_pk.all;
entity stale_tb is end;
architecture a of stale_tb is
begin
  process begin report integer'image(second); wait; end process;
end;
