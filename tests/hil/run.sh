#!/usr/bin/env bash
# Hardware-in-the-loop tests: the library on the MSeq board, through its USB-C port, found by its
# USB ID (or SERIAL).
#
# With the probe (default): needs an STLink on the board's SWD header. Flashes
# tests/hil/enter_bootloader in place of the board's app: it jumps into the ROM bootloader at each
# reset, as holding BOOT during RESET does, so that the tests need no one at the board. The last
# test writes its debug build over USB, which the probe then checks. Flash the board's app back
# afterwards.
#
# Over USB alone (--usb), as an end user: needs someone at the board, the STLink unplugged, and the
# board switched off and on since a probe was attached. Asks for BOOT and RESET twice. The last
# test writes mseq_rt's demo (MSEQ_RT, ../mseq_rt by default) into the chip's flash, and leaves it
# running.
#
# Usage: tests/hil/run.sh [--usb] [test name filter]
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
CHIP=STM32F413CHUx
TARGET=thumbv7em-none-eabihf
# Last: it restarts the board into the app it wrote.
LAST=the_app_written_boots

MODE=probe
if [[ ${1:-} == --usb ]]; then
    MODE=usb
    shift
fi
export HIL_MODE=$MODE

if [[ $MODE == probe ]]; then
    HELPER=tests/hil/enter_bootloader/target/$TARGET
    echo "=== The board's app becomes the jump into its bootloader"
    (cd tests/hil/enter_bootloader && cargo build --release && cargo build)
    probe-rs download --chip "$CHIP" "$HELPER/release/enter_bootloader"
    probe-rs reset --chip "$CHIP"
    # Until the bootloader runs: a byte it gets while it starts can mislead its baud rate
    # detection, which then holds until the next reset.
    sleep 1
    export HIL_APP=$HELPER/debug/enter_bootloader
else
    MSEQ_RT=${MSEQ_RT:-../mseq_rt}
    echo "=== The app to write: mseq_rt's demo"
    (cd "$MSEQ_RT/demo" && cargo build --target "$TARGET" --profile board)
    export HIL_APP=$MSEQ_RT/demo/target/$TARGET/board/demo
fi

echo "=== Tests"
cargo test --release --test hil -- --ignored --test-threads 1 --nocapture --skip "$LAST" "$@"
if [[ $# -eq 0 ]]; then
    cargo test --release --test hil -- --ignored --nocapture --exact "$LAST"
    if [[ $MODE == probe ]]; then
        echo "=== The chip's flash holds the app written over USB"
        probe-rs verify --chip "$CHIP" "$HIL_APP"
        echo "=== The board's flash holds tests/hil/enter_bootloader: flash its app back"
    fi
fi
