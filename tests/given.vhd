library ieee; use ieee.std_logic_1164.all;
entity leaf is
  generic (W : integer := 1; NAME : string := "n");
  port (d : in std_logic_vector(W - 1 downto 0) := (others => '0'));
end;
architecture a of leaf is begin
  process begin report leaf'instance_name & " " & NAME & integer'image(W) & " " & integer'image(d'length); wait; end process;
end;
library ieee; use ieee.std_logic_1164.all;
entity gtop is generic (W : integer := 2); end;
architecture a of gtop is
  signal s : std_logic_vector(7 downto 0);
begin
  u1 : entity work.leaf port map (d => (others => '1'));
  u2 : entity work.leaf generic map (W => 5);
  u3 : entity work.leaf generic map (NAME => "x", W => W) port map (d => s(W - 1 downto 0));
  process begin report integer'image(W); wait; end process;
end;
