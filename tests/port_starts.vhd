-- A signal that a port drives starts from the default value of the port.
library ieee; use ieee.std_logic_1164.all;
entity pi_leaf is
  generic (drive : boolean := true);
  port (o : out std_logic; d : out std_logic := '0'; n : out integer := 4;
        io : inout std_logic_vector(1 downto 0); b : buffer bit; i : in std_logic := '1');
end;
architecture a of pi_leaf is begin
  g : if drive generate
    process begin wait for 2 ns; o <= '1'; d <= '1'; n <= 3; io(0) <= '1'; b <= '1'; wait; end process;
  end generate;
end;

library ieee; use ieee.std_logic_1164.all;
entity pi_mid is
  port (o : out std_logic := 'Z'; d : out std_logic; n : out integer := 9;
        io : inout std_logic_vector(1 downto 0) := "LL"; b : buffer bit := '1');
end;
architecture a of pi_mid is begin
  u : entity work.pi_leaf port map (o => o, d => d, n => n, io => io, b => b);
end;

library ieee; use ieee.std_logic_1164.all;
entity pi1 is end;
architecture a of pi1 is
  signal o, d : std_logic := '0'; signal n : integer := 7; signal b : bit;
  signal io : std_logic_vector(1 downto 0) := "00";
  signal o2, d2 : std_logic := '0'; signal n2 : integer := 7; signal b2 : bit;
  signal io2 : std_logic_vector(1 downto 0) := "00";
  signal bus_s : std_logic := '0'; signal mine : std_logic := '1'; signal lone : std_logic := '1';
  signal x1, x2 : std_logic; signal m1, m2 : integer; signal y1, y2 : std_logic_vector(1 downto 0); signal c1, c2 : bit;
  function show(o, d : std_logic; n : integer; io : std_logic_vector; b : bit) return string is begin
    return std_logic'image(o) & std_logic'image(d) & " " & integer'image(n) & " " & to_string(io) & " " & bit'image(b);
  end;
begin
  driven : entity work.pi_mid port map (o, d, n, io, b);
  idle : entity work.pi_leaf generic map (drive => false) port map (o2, d2, n2, io2, b2);
  -- Two sources of one resolved signal, one of them a process here.
  two_a : entity work.pi_leaf port map (o => bus_s, d => x1, n => m1, io => y1, b => c1);
  two_b : entity work.pi_leaf generic map (drive => false) port map (o => open, d => bus_s, n => m2, io => y2, b => c2);
  mine <= '0' after 1 ns;
  both : entity work.pi_leaf port map (o => mine, d => x2, n => open, io => open, b => open);
  process begin
    for i in 0 to 3 loop
      report show(o, d, n, io, b) & " | " & show(o2, d2, n2, io2, b2) & " | " & std_logic'image(bus_s) & std_logic'image(mine) & std_logic'image(lone);
      wait for 1 ns;
    end loop;
    wait;
  end process;
  process (o, mine) begin
    report "event " & std_logic'image(o) & std_logic'image(mine) & " at " & time'image(now);
  end process;
end;
