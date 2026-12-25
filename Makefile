# Clorus Build System Makefile

.PHONY: all build build-release install clean test help

# Default target
all: build-release

# Help message
help:
	@echo "╔════════════════════════════════════╗"
	@echo "║  Clorus Build System               ║"
	@echo "╚════════════════════════════════════╝"
	@echo ""
	@echo "Available targets:"
	@echo "  make build          - Build debug binaries"
	@echo "  make build-release  - Build release binaries (default)"
	@echo "  make install        - Install to ~/.clorus (or INSTALL_DIR)"
	@echo "  make test           - Run the Rust tests and the language suite"
	@echo "  make clean          - Clean build artifacts"
	@echo "  make help           - Show this help"
	@echo ""
	@echo "Environment variables:"
	@echo "  INSTALL_DIR         - Installation directory (default: ~/.clorus)"
	@echo ""

# Build the toolchain (the clorus binary and the runtime archive)
build:
	./scripts/build/build.sh --debug

build-release:
	./scripts/build/build.sh

# Build, install to INSTALL_DIR (default: ~/.clorus) and check the install
install:
	./scripts/install/install.sh $(INSTALL_DIR)

# Run the Rust tests and the language suite on both engines
test: build-release
	cargo test --workspace --release
	./tests/run_all_tests.sh

# Clean build artifacts
clean:
	cargo clean
