-- Exercises the language subset of the first slice. The transcript must match GHDL's.
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

package features_pkg is
  constant DATA_W : positive := 8;
  constant MAGIC  : std_logic_vector(7 downto 0) := x"A5";
  type state_t is (idle, load, shift, done);
  subtype byte_t is std_logic_vector(DATA_W - 1 downto 0);
end package;

library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
use work.features_pkg.all;

-- A shift register that serializes a byte, MSB first.
entity serializer is
  generic (WIDTH : positive := 8);
  port (
    clk, rst : in  std_logic;
    start    : in  std_logic;
    data     : in  std_logic_vector(WIDTH - 1 downto 0);
    sout     : out std_logic;
    busy     : out std_logic
  );
end entity;

architecture rtl of serializer is
  signal state : state_t := idle;
  signal sreg  : std_logic_vector(WIDTH - 1 downto 0);
  signal count : integer range 0 to WIDTH := 0;
begin
  process (clk)
  begin
    if rising_edge(clk) then
      if rst = '1' then
        state <= idle;
        count <= 0;
      else
        case state is
          when idle =>
            if start = '1' then
              state <= load;
            end if;
          when load =>
            sreg  <= data;
            count <= WIDTH;
            state <= shift;
          when shift =>
            sreg  <= sreg(WIDTH - 2 downto 0) & '0';
            count <= count - 1;
            if count = 1 then
              state <= done;
            end if;
          when others =>
            state <= idle;
        end case;
      end if;
    end if;
  end process;

  sout <= sreg(WIDTH - 1) when state = shift else '0';
  busy <= '0' when state = idle else '1';
end architecture;

library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;
use work.features_pkg.all;

entity features_tb is
end entity;

architecture sim of features_tb is
  constant PERIOD : time := 10 ns;

  component serializer is
    generic (WIDTH : positive := 8);
    port (
      clk, rst : in  std_logic;
      start    : in  std_logic;
      data     : in  std_logic_vector(WIDTH - 1 downto 0);
      sout     : out std_logic;
      busy     : out std_logic
    );
  end component;

  signal clk   : std_logic := '0';
  signal rst   : std_logic := '1';
  signal start : std_logic := '0';
  signal data  : byte_t    := (others => '0');
  signal sout  : std_logic;
  signal busy  : std_logic;
  signal stop  : boolean   := false;

  signal bus_w : std_logic_vector(3 downto 0);
  signal en_a  : std_logic := '0';
  signal en_b  : std_logic := '0';
  signal comb  : std_logic_vector(3 downto 0);
  signal pulse : std_logic := '0';
  signal slow  : std_logic := '0';
  signal acc   : unsigned(7 downto 0) := (others => '0');
  signal parity : std_logic_vector(DATA_W - 1 downto 0);
begin
  clk <= not clk after PERIOD / 2 when not stop else '0';

  dut : serializer
    generic map (WIDTH => DATA_W)
    port map (clk => clk, rst => rst, start => start, data => data, sout => sout, busy => busy);

  -- Two drivers on one resolved bus.
  bus_w <= "1010" when en_a = '1' else (others => 'Z');
  bus_w <= "0110" when en_b = '1' else "ZZZZ";

  -- A combinational process over everything it reads.
  process (all)
    variable tmp : std_logic_vector(3 downto 0);
  begin
    tmp := bus_w xor "0011";
    for i in tmp'range loop
      if bus_w(i) = 'Z' then
        tmp(i) := '-';
      end if;
    end loop;
    comb <= tmp;
  end process;

  -- Running xor of the data bits, one generate per bit.
  parity(0) <= data(0);
  gen : for i in 1 to DATA_W - 1 generate
    parity(i) <= parity(i - 1) xor data(i);
  end generate;

  gen_on : if DATA_W = 8 generate
    slow <= transport pulse after 7 ns;
  end generate;

  monitor : process
  begin
    wait until rising_edge(clk) and busy = '1';
    report "bit " & std_logic'image(sout) & " at " & time'image(now);
  end process;

  assert not (en_a = '1' and en_b = '1') or bus_w = "XX10"
    report "bus contention value wrong: " & to_string(bus_w) severity error;

  stim : process
    variable v     : unsigned(7 downto 0) := x"3C";
    variable total : integer := 0;
    variable n     : natural := 0;
  begin
    wait for 2 * PERIOD;
    wait until falling_edge(clk);
    rst <= '0';
    data  <= MAGIC;
    start <= '1';
    wait until rising_edge(clk);
    wait for 1 ns;
    start <= '0';
    wait until busy = '0' for 200 ns;
    report "serializer done, busy=" & std_logic'image(busy) & " parity=" & to_string(parity);

    -- numeric_std
    v := v + 200;
    report "v + 200 = " & integer'image(to_integer(v)) & " hex " & to_hstring(v);
    v := shift_left(v, 2) or x"01";
    report "shifted = " & to_string(std_logic_vector(v));
    report "signed = " & integer'image(to_integer(signed(v)));
    report "resize = " & to_string(resize(signed(v(3 downto 0)), 6)) & " " & to_string(resize(v, 4));
    report "mul = " & integer'image(to_integer(v(3 downto 0) * v(7 downto 4))) & " len " & integer'image(v'length);
    acc <= to_unsigned(250, 8);
    wait for 0 ns;
    acc <= acc + 10;
    wait for 0 ns;
    assert acc = 4 report "acc wrap" severity failure;
    assert acc > 3 and acc <= 4 and acc /= "00000101" report "acc compare" severity failure;
    report "acc = " & integer'image(to_integer(acc)) & " div " & integer'image(to_integer(acc / 3)) & " mod " & integer'image((-7) mod 3) & " rem " & integer'image((-7) rem 3);

    -- loops
    for i in 0 to 9 loop
      next when i mod 2 = 1;
      exit when i = 8;
      total := total + i;
    end loop;
    while n < 5 loop
      n := n + 1;
    end loop;
    report "total = " & integer'image(total) & " n = " & integer'image(n) & " 2**10 = " & integer'image(2 ** 10);

    -- resolution
    en_a <= '1';
    wait for 1 ns;
    report "bus a = " & to_string(bus_w) & " comb = " & to_string(comb);
    en_b <= '1';
    wait for 1 ns;
    report "bus ab = " & to_string(bus_w) & " comb = " & to_string(comb);
    en_a <= '0';
    wait for 1 ns;
    report "bus b = " & to_string(bus_w) & " comb = " & to_string(comb);
    en_b <= '0';
    wait for 1 ns;
    report "bus z = " & to_string(bus_w) & " comb = " & to_string(comb);

    -- delays: an inertial pulse shorter than the delay is rejected, a transport one is not
    pulse <= '1', '0' after 3 ns;
    wait on slow for 50 ns;
    report "slow rose: " & std_logic'image(slow) & " at " & time'image(now);
    wait on slow for 50 ns;
    report "slow fell: " & std_logic'image(slow) & " at " & time'image(now);
    pulse <= '1' after 5 ns;
    pulse <= '0' after 2 ns;
    wait for 20 ns;
    report "pulse after preemption: " & std_logic'image(pulse);
    wait until pulse'event for 15 ns;
    report "timeout at " & time'image(now) & " stop=" & boolean'image(stop);

    stop <= true;
    wait;
  end process;
end architecture;
