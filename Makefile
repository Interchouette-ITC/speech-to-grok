# speech-to-grok developer targets

include make/common.mk
include make/rust.mk

.DEFAULT_GOAL := help

.PHONY: help

help:
	@echo "speech-to-grok targets"
	@echo ""
	@echo "  make build         cargo build --workspace"
	@echo "  make check         cargo check --workspace"
	@echo "  make test          cargo test --workspace"
	@echo "  make lint          em dash check, formatting, and clippy"
	@echo "  make format        cargo fmt"
	@echo "  make audit         cargo audit"
	@echo "  make deny          cargo deny check"
