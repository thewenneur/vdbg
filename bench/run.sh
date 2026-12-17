#!/bin/bash
# Times vdbg on open-source designs, and GHDL or Icarus Verilog on the same runs when they
# are installed. Usage: bench/run.sh [vdbg binary] [work folder]
# Needs git and network access to clone the designs (once, into the work folder).
set -e
VDBG=$(realpath "${1:-target/release/vdbg}")
WORK=$(realpath -m "${2:-/tmp/vdbg-bench}")
NEORV32_REV=2fc2672
PICORV32_REV=ef203c2
mkdir -p "$WORK"

# Seconds taken by a command, its output in $WORK/last.log.
seconds() {
  local start end
  start=$(date +%s.%N)
  "$@" >"$WORK/last.log" 2>&1 || { echo "failed: $*" >&2; tail -5 "$WORK/last.log" >&2; return 1; }
  end=$(date +%s.%N)
  printf '%.1f' "$(echo "$end - $start" | bc)"
}

clone() { # url rev folder
  [ -d "$3" ] && return
  git clone -q "$1" "$3"
  git -C "$3" checkout -q "$2"
}

row() { printf '| %s | %s | %s | %s |\n' "$1" "$2" "$3" "$4"; }
echo "| Design | Run | vdbg | Reference |"
echo "| --- | --- | --- | --- |"

# NEORV32: the processor's own testbench, VHDL-2008.
clone https://github.com/stnolting/neorv32 $NEORV32_REV "$WORK/neorv32-src"
files=$(sed "s|\$NEORV32_HOME|$WORK/neorv32-src|" "$WORK/neorv32-src/rtl/file_list_core.f";
        ls "$WORK"/neorv32-src/sim/*.vhd | grep -v neorv32_tb.vhd; echo "$WORK/neorv32-src/sim/neorv32_tb.vhd")
mkdir -p "$WORK/neorv32-vdbg" && cd "$WORK/neorv32-vdbg"
"$VDBG" vlib neorv32 >/dev/null
"$VDBG" vcom -2008 -quiet -work neorv32 $files >/dev/null
for t in "0 ns" "1 ms"; do
  v=$(seconds "$VDBG" vsim -c -do "run $t; quit" neorv32.neorv32_tb)
  g=-
  if command -v ghdl >/dev/null; then
    mkdir -p "$WORK/neorv32-ghdl" && cd "$WORK/neorv32-ghdl"
    [ -f neorv32-obj08.cf ] || ghdl -a --std=08 --work=neorv32 $files
    g="$(seconds ghdl -r --std=08 --work=neorv32 neorv32_tb --stop-time="${t// /}") s (GHDL $(ghdl --version | head -1 | cut -d' ' -f2))"
    cd "$WORK/neorv32-vdbg"
  fi
  row NEORV32 "run $t" "$v s" "$g"
done

# PicoRV32: its small Verilog testbench, against Icarus Verilog.
clone https://github.com/YosysHQ/picorv32 $PICORV32_REV "$WORK/picorv32"
cd "$WORK/picorv32"
"$VDBG" vlib work >/dev/null
"$VDBG" vlog -quiet testbench_ez.v picorv32.v >/dev/null
v=$(seconds "$VDBG" vsim -c -do "run -all; quit" testbench)
i=-
if command -v iverilog >/dev/null; then
  iverilog -o ez.vvp testbench_ez.v picorv32.v
  i="$(seconds vvp -n ez.vvp) s (Icarus $(iverilog -V 2>&1 | head -1 | cut -d' ' -f4))"
fi
row PicoRV32 "run -all" "$v s" "$i"
