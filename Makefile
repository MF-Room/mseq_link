# The library, the protocol and the server on both targets, and the HIL helper, each from its own
# directory.
TARGET := thumbv7em-none-eabihf

lint:
	cargo fmt --all --check
	cargo clippy --all-targets -- -D warnings -D missing_docs
	cd protocol && cargo clippy --target $(TARGET) -- -D warnings -D missing_docs
	cd server && cargo fmt --check && cargo clippy --release -- -D warnings -D missing_docs
	cd tests/hil/enter_bootloader && cargo fmt --check && cargo clippy --release -- -D warnings -D missing_docs

# Against a fake board: no hardware.
test:
	cargo test --workspace

# On the board, through its USB-C port, with an STLink for the setup (see tests/hil/run.sh).
hil:
	tests/hil/run.sh

# On the board, through its USB-C port alone, as an end user, pressing BOOT and RESET when asked.
hil_usb:
	tests/hil/run.sh --usb

.PHONY: lint test hil hil_usb
