package rpk is
  constant WHO : string := "first";
end;
entity rtop is end;
architecture a of rtop is begin
  process begin report "old architecture"; wait; end process;
end;
