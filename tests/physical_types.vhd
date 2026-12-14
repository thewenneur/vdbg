-- A physical type of the design: its units, arithmetic, comparison.
entity ph1 is
end entity;

architecture a of ph1 is
  type distance is range 0 to 1e9 units
    um;
    mm = 1000 um;
    inch = 25400 um;
    foot = 12 inch;
  end units;
  constant step : distance := 2 mm;
  signal d : distance := 1 foot;
begin
  process
    variable v : distance;
  begin
    report "a foot is " & integer'image(d / um) & " um, " & integer'image(foot / mm) & " mm";
    v := 3 * step + 250 um;
    report "v = " & integer'image(v / um) & " um";
    d <= abs (v - inch) / 2;
    wait for 1 ns;
    report "d = " & integer'image(d / um) & " um, more than a mm: " & boolean'image(d > mm);
    wait;
  end process;
end architecture;
