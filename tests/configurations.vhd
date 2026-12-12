entity cell is generic (N : integer := 0); port (o : out integer); end;
architecture one of cell is begin o <= 1 + N; end;
architecture two of cell is begin o <= 2 + N; end;
entity other is generic (M : integer := 0); port (q : out integer); end;
architecture a of other is begin q <= 30 + M; end;
entity ctop is end;
architecture a of ctop is
  component cell is generic (N : integer := 0); port (o : out integer); end component;
  signal a1, a2, a3, a4 : integer;
  for u4 : cell use entity work.cell(one) generic map (N => 400);
begin
  u1 : cell port map (o => a1);
  u2 : cell generic map (N => 10) port map (o => a2);
  u3 : cell port map (o => a3);
  u4 : cell port map (o => a4);
  process begin wait for 1 ns;
    report integer'image(a1) & " " & integer'image(a2) & " " & integer'image(a3) & " " & integer'image(a4); wait;
  end process;
end;
configuration c1 of ctop is
  for a
    for u1 : cell use entity work.cell(one); end for;
    for u2, u3 : cell use entity work.cell(two); end for;
  end for;
end;
configuration c2 of ctop is
  for a
    for u1, u2 : cell use entity work.cell(two); end for;
    for u3 : cell use entity work.other(a) generic map (M => 5) port map (q => o); end for;
  end for;
end;
entity deep is port (o : out integer); end;
architecture s of deep is
  component cell is generic (N : integer := 0); port (o : out integer); end component;
begin
  g : for i in 0 to 0 generate
    inner : cell generic map (N => 1000) port map (o => o);
  end generate;
end;
entity ctop2 is end;
architecture a of ctop2 is
  component deep is port (o : out integer); end component;
  component cell is generic (N : integer := 0); port (o : out integer); end component;
  signal a1, a2, a3, a4 : integer := -1;
  for all : cell use entity work.cell(one);
begin
  u1 : deep port map (o => a1);
  u2 : configuration work.c1;
  u3 : cell port map (o => a3);
  u4 : cell port map (o => a4);
  process begin wait for 1 ns;
    report integer'image(a1) & " " & integer'image(a3) & " " & integer'image(a4); wait;
  end process;
end;
configuration c3 of ctop2 is
  for a
    for u1 : deep use entity work.deep(s);
      for s
        for g
          for inner : cell use entity work.cell(two); end for;
        end for;
      end for;
    end for;
  end for;
end;
configuration c5x of deep is
  for s
    for g for all : cell use entity work.cell(one); end for; end for;
  end for;
end;
configuration c4 of ctop2 is
  for a
    for u1 : deep use configuration work.c5x; end for;
  end for;
end;
entity dtop is end;
architecture a of dtop is
  component cell is generic (N : integer := 0); port (o : out integer); end component;
  signal a1, a2 : integer;
  for u1 : cell use entity work.other(a) generic map (M => N * 2) port map (q => o);
begin
  u1 : cell generic map (N => 4) port map (o => a1);
  u2 : cell generic map (N => 4) port map (o => a2);
  process begin wait for 1 ns; report integer'image(a1) & " " & integer'image(a2); wait; end process;
end;
configuration d1 of dtop is
  for a
    for u2 : cell use entity work.other(a) generic map (M => N + 1) port map (q => o); end for;
  end for;
end;
