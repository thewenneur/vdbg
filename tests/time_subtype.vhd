-- A subtype of time: its default value is its left bound, and its bounds are its own.
entity time_sub is end entity;
architecture a of time_sub is
  subtype ttime is time range 1 ns to 1 hr;
  signal s : delay_length;
  signal u : ttime;
begin
  process
    variable d : delay_length;
    variable k : ttime;
    variable t : time;
  begin
    report time'image(d) & " " & time'image(k) & " " & time'image(ttime'left) & " " & time'image(delay_length'left)
      & " " & time'image(s) & " " & time'image(u) & " " & time'image(ttime'high) & " " & boolean'image(t = time'left);
    wait for 1 ns;
    d := 5 ns - 6 ns;
    wait;
  end process;
end architecture;
