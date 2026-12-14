#!/bin/sh
# Runs the three demonstration test benches of OSVVM (release 2026.09) with vdbg.
# Usage: docs/osvvm-demos.sh [directory to work in]   (vdbg must be on the PATH,
# or set VDBG=/path/to/vdbg)
set -e
VDBG=${VDBG:-vdbg}
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "${1:-osvvm-demos}"
cd "${1:-osvvm-demos}"
[ -d OSVVM ] || git clone --depth 1 --branch 2026.09 https://github.com/OSVVM/OSVVM
O=OSVVM

# docs/osvvm.files: the order of OSVVM's osvvm.pro, for a VHDL-2008 simulator.
"$VDBG" vlib osvvm
"$VDBG" vcom -2008 -work osvvm $(for f in $(cat "$HERE/osvvm.files"); do echo "$O/$f"; done)

"$VDBG" vlib work
for demo in AlertLog_Demo_Global AlertLog_Demo_Hierarchy Demo_Rand; do
  # The demos call `print`, which OSVVM moved to TranscriptPkg: add the use clause.
  sed 's/use osvvm.TranscriptBasePkg.all ;/use osvvm.TranscriptBasePkg.all ; use osvvm.TranscriptPkg.all ;/' \
    "$O/demo/$demo.vhd" > "$demo.vhd"
  "$VDBG" vcom -2008 "$demo.vhd"
  "$VDBG" vsim -c -do "run -all; quit" "$demo" </dev/null
done
