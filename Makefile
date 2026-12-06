# The library, the protocol and the server on both targets, and the HIL helper, each from its own
# directory. Last, that the server's image is up to date.
TARGET := thumbv7em-none-eabihf

# A hash of what src/server.elf is built from: the files of server/ and protocol/ that git doesn't
# ignore, committed or not, as on disk. The same on every machine.
SOURCES = git ls-files -z --cached --others --exclude-standard server protocol | LC_ALL=C sort -z \
	| xargs -0 git hash-object | git hash-object --stdin

lint:
	cargo fmt --all --check
	cargo clippy --all-targets -- -D warnings -D missing_docs
	cd protocol && cargo clippy --target $(TARGET) -- -D warnings -D missing_docs
	cd server && cargo fmt --check && cargo clippy --release -- -D warnings -D missing_docs
	cd tests/hil/enter_bootloader && cargo fmt --check && cargo clippy --release -- -D warnings -D missing_docs
	@$(MAKE) --no-print-directory server_check

# Against a fake board: no hardware.
test:
	cargo test --workspace

# The server's image, which the library embeds and uploads: rebuild it after changing server/ or
# protocol/.
server:
	cd server && cargo build --profile image
	install -m 644 server/target/$(TARGET)/image/mseq_link_server src/server.elf
	$(SOURCES) > src/server.elf.sources

# That src/server.elf was built from server/ and protocol/ as they are.
server_check:
	@test "$$($(SOURCES))" = "$$(cat src/server.elf.sources)" || \
	  { echo "server/ or protocol/ changed since src/server.elf was built: run make server"; exit 1; }

# On the board, through its USB-C port, with an STLink for the setup (see tests/hil/run.sh).
hil: server_check
	tests/hil/run.sh

# On the board, through its USB-C port alone, as an end user, pressing BOOT and RESET when asked.
hil_usb: server_check
	tests/hil/run.sh --usb

.PHONY: lint test server server_check hil hil_usb
