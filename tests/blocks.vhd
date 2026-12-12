entity blk1 is end;
architecture a of blk1 is
  signal s, t, en : bit; signal n, m, k : integer := 0; signal clk : bit;
begin
  clk <= not clk after 5 ns;
  en <= '1' after 12 ns, '0' after 31 ns;
  s <= not s after 3 ns;
  b1 : block
    generic (W : integer := 4; F : integer := 1);
    generic map (W => 8);
    port (a : in bit; q : out integer; r : out integer := 7);
    port map (a => s, q => n, r => open);
    signal local : integer := W * F;
  begin
    q <= local + 1 when a = '1' else local;
    r <= 3;
  end block;
  b2 : block (en = '1')
    signal inner : bit;
  begin
    t <= guarded s;
    m <= guarded m + 1 after 4 ns;
    inner <= guarded not s when clk = '1' else s;
    process begin wait for 20 ns; report "guard " & boolean'image(guard) & bit'image(inner); wait; end process;
    b3 : block (guard and clk = '1') begin
      k <= guarded k + 10 after 1 ns;
    end block;
  end block;
  process begin
    for i in 1 to 8 loop
      wait for 7 ns;
      report bit'image(s) & bit'image(t) & " " & integer'image(n) & " " & integer'image(m) & " " & integer'image(k);
    end loop;
    wait;
  end process;
end;
