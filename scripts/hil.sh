#!/usr/bin/env bash
# Hardware-in-the-loop tests: the library on the MSeq board, through its USB-C port.
#
# Needs an STLink on the board's SWD header, for the setup only, and the board's USB-C port on this
# host (SERIAL, /dev/ttyUSB0 by default).
#
# Flashes hil/enter_bootloader in place of the board's app: it jumps into the ROM bootloader at
# each reset, as holding BOOT during RESET does, so that the tests need no one at the board. Flash
# the app back afterwards.
#
# Usage: scripts/hil.sh [test name filter]
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
CHIP=STM32F413CHUx
HELPER=hil/enter_bootloader/target/thumbv7em-none-eabihf/release/enter_bootloader

echo "=== The board's app becomes the jump into its bootloader"
(cd hil/enter_bootloader && cargo build --release)
probe-rs download --chip "$CHIP" "$HELPER"
probe-rs reset --chip "$CHIP"
# Until the bootloader runs: a byte it gets while it starts can mislead its baud rate detection,
# which then holds until the next reset.
sleep 1

echo "=== Tests"
cargo test --release --test hil -- --ignored --test-threads 1 --nocapture \
    --skip restart_boots_the_app "$@"
# Last: the board then runs its app.
if [[ $# -eq 0 ]]; then
    cargo test --release --test hil -- --ignored --nocapture --exact restart_boots_the_app
fi

echo "=== The board's flash holds hil/enter_bootloader: flash its app back"
