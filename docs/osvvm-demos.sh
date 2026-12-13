#!/bin/sh
# Runs the three demonstration test benches of OSVVM (release 2026.09) with vdbg.
# Usage: docs/osvvm-demos.sh [directory to work in]   (vdbg must be on the PATH,
# or set VDBG=/path/to/vdbg)
set -e
VDBG=${VDBG:-vdbg}
mkdir -p "${1:-osvvm-demos}"
cd "${1:-osvvm-demos}"
[ -d OSVVM ] || git clone --depth 1 --branch 2026.09 https://github.com/OSVVM/OSVVM
O=OSVVM

# The order of OSVVM's osvvm.pro, for a VHDL-2008 simulator.
FILES="
  IfElsePkg.vhd
  OsvvmTypesPkg.vhd
  SetGetBoundedGenericPkg.vhd
  SetGetBoundedPkg_Instances.vhd
  OsvvmScriptSettingsPkg.vhd
  OsvvmScriptSettingsPkg_default.vhd
  OsvvmSettingsPkg.vhd
  OsvvmSettingsPkg_default.vhd
  TextUtilPkg.vhd
  FileUtilPkg.vhd
  ResolutionPkg.vhd
  NamePkg.vhd
  OsvvmGlobalPkg.vhd
  CoverageVendorApiPkg_default.vhd
  NameStorePkg.vhd
  TranscriptBasePkg.vhd
  deprecated/LanguageSupport2019Pkg_c.vhd
  deprecated/FileLinePathPkg_c.vhd
  deprecated/AssertApiPkg_c.vhd
  AlertLogPkg.vhd
  IdFifoPtPkg.vhd
  TbUtilPkg.vhd
  MessageListPkg.vhd
  SortListPkg_int.vhd
  RandomBasePkg.vhd
  RandomPkg.vhd
  RandomProcedurePkg.vhd
  CoveragePkg.vhd
  CoveragePtPkg.vhd
  DelayCoveragePkg.vhd
  ResizePkg.vhd
  deprecated/DynamicVectorPkg_IntV_c.vhd
  deprecated/DynamicVectorPkg_slv_c.vhd
  ScoreboardGenericPkg.vhd
  ScoreboardPkg_IntV.vhd
  ScoreboardPkg_slv.vhd
  ScoreboardPkg_int.vhd
  ScoreboardPkg_signed.vhd
  ScoreboardPkg_unsigned.vhd
  MemorySupportPkg.vhd
  MemoryGenericPkg.vhd
  MemoryPkg.vhd
  TranscriptPkg.vhd
  ReportPkg.vhd
  deprecated/RandomPkg2019_c.vhd
  ClockResetPkg.vhd
  OsvvmContext.vhd
"
"$VDBG" vlib osvvm
"$VDBG" vcom -2008 -work osvvm $(for f in $FILES; do echo "$O/$f"; done)

"$VDBG" vlib work
for demo in AlertLog_Demo_Global AlertLog_Demo_Hierarchy Demo_Rand; do
  # The demos call `print`, which OSVVM moved to TranscriptPkg: add the use clause.
  sed 's/use osvvm.TranscriptBasePkg.all ;/use osvvm.TranscriptBasePkg.all ; use osvvm.TranscriptPkg.all ;/' \
    "$O/demo/$demo.vhd" > "$demo.vhd"
  "$VDBG" vcom -2008 "$demo.vhd"
  "$VDBG" vsim -c -do "run -all; quit" "$demo" </dev/null
done
