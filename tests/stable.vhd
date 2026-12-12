entity st1 is end;
architecture a of st1 is
  signal s : bit; signal n : integer := 0; signal st, q5, st0 : boolean;
begin
  s <= '1' after 3 ns, '0' after 5 ns, '1' after 12 ns, '1' after 20 ns, '0' after 21 ns;
  n <= 1 after 4 ns, 1 after 9 ns, 2 after 10 ns;
  st <= s'stable(4 ns);
  q5 <= n'quiet(2 ns);
  st0 <= s'stable;
  process begin
    wait on s'stable(4 ns);
    report "stable " & boolean'image(s'stable(4 ns)) & " at " & time'image(now);
  end process;
  process (n'quiet(2 ns)) begin
    report "quiet " & boolean'image(n'quiet(2 ns)) & " at " & time'image(now);
  end process;
  process (st0) begin
    report "st0 " & boolean'image(st0) & " at " & time'image(now);
  end process;
  process begin
    wait until not s'stable; report "event at " & time'image(now);
  end process;
  process begin
    for i in 1 to 6 loop wait for 5 ns; report boolean'image(st) & boolean'image(q5) & boolean'image(st0); end loop; wait;
  end process;
end;
