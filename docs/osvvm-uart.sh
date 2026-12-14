#!/bin/sh
# Runs the ten test benches of OSVVM's UART verification component (OsvvmLibraries
# 2026.09) with vdbg. Each must end with "DONE  PASSED".
# Usage: docs/osvvm-uart.sh [directory to work in]   (vdbg must be on the PATH,
# or set VDBG=/path/to/vdbg)
set -e
VDBG=${VDBG:-vdbg}
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "${1:-osvvm-uart}"
cd "${1:-osvvm-uart}"
if [ ! -d OsvvmLibraries ]; then
  git clone --depth 1 --branch 2026.09 https://github.com/OSVVM/OsvvmLibraries
  git -C OsvvmLibraries submodule update --init --depth 1 osvvm Common UART
fi
L=OsvvmLibraries

# docs/osvvm.files: the order of OSVVM's osvvm.pro, for a VHDL-2008 simulator.
"$VDBG" vlib osvvm
"$VDBG" vcom -2008 -work osvvm $(for f in $(cat "$HERE/osvvm.files"); do echo "$L/osvvm/$f"; done)

# The order of Common/src/build.pro, without the interfaces of VHDL-2019.
C=$L/Common/src
"$VDBG" vlib osvvm_common
"$VDBG" vcom -2008 -work osvvm_common \
  $C/ModelParametersPtPkg.vhd $C/ModelParametersSingletonPkg.vhd $C/FifoFillPkg_slv.vhd \
  $C/deprecated/StreamTransactionPkg.vhd $C/deprecated/StreamTransactionArrayPkg.vhd \
  $C/deprecated/AddressBusTransactionPkg.vhd $C/deprecated/AddressBusTransactionArrayPkg.vhd \
  $C/deprecated/AddressBusResponderTransactionPkg.vhd \
  $C/deprecated/AddressBusResponderTransactionArrayPkg.vhd \
  $C/AddressBusVersionCompatibilityPkg.vhd $C/InterruptGlobalSignalPkg.vhd \
  $C/deprecated/InterruptHandler_c.vhd $C/deprecated/InterruptHandlerComponentPkg_c.vhd \
  $C/InterruptGeneratorBit.vhd $C/InterruptGeneratorBitVti.vhd \
  $C/InterruptGeneratorComponentPkg.vhd $C/OsvvmCommonContext.vhd

# The order of UART/build.pro.
U=$L/UART/src
"$VDBG" vlib osvvm_uart
"$VDBG" vcom -2008 -work osvvm_uart $U/UartTbPkg.vhd $U/ScoreboardPkg_Uart.vhd \
  $U/UartTxComponentPkg.vhd $U/UartRxComponentPkg.vhd $U/UartContext.vhd \
  $U/UartTx.vhd $U/UartRx.vhd

# OSVVM's scripts write this package for each test suite.
T=$L/UART/testbench
cat > OsvvmTestCommonPkg.vhd <<EOF
library osvvm ;
context osvvm.OsvvmContext ;
package OsvvmTestCommonPkg is
  constant PATH_TO_TEST_SRC          : string  := "$PWD/$T/" ;
  constant PATH_TO_VALIDATED_RESULTS : string  := PATH_TO_TEST_SRC & "../ValidatedResults/" ;
  constant CHECK_TRANSCRIPT          : boolean := PATH_TO_TEST_SRC'length > 0 ;
  constant BUILD_NAME                : string  := "vdbg" ;
  constant TEST_SUITE_NAME           : string  := "UART" ;
  constant PATH_TO_RESULTS           : string  := "./results/" ;
  constant RESULTS_DIR               : string  := PATH_TO_RESULTS ;
  constant VALIDATED_RESULTS_DIR     : string  := PATH_TO_VALIDATED_RESULTS ;
end package OsvvmTestCommonPkg ;
EOF
"$VDBG" vlib osvvm_TbUart
"$VDBG" vcom -2008 -work osvvm_TbUart OsvvmTestCommonPkg.vhd $T/TestCtrl_e.vhd $T/TbUart.vhd
for t in SendGet1 SendGet2 Options1 Options2 Checkers1 Checkers2 Scoreboard1 Overload1 \
  UartX1_1 UartX1_2; do
  "$VDBG" vcom -2008 -work osvvm_TbUart "$T/TbUart_$t.vhd"
  "$VDBG" vsim -c -do "run -all; quit" "osvvm_TbUart.TbUart_$t" </dev/null | grep "DONE"
done
