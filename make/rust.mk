# Rust workspace targets.

CARGO ?= cargo

.PHONY: build check test lint format audit deny

build:
	cd $(ROOT) && $(CARGO) build --workspace

check:
	cd $(ROOT) && $(CARGO) check --workspace

test:
	cd $(ROOT) && $(CARGO) test --workspace

lint:
	@if rg -n -g '!.git/**' -g '!target/**' -g '!.cursor/**' -g '!.env' -g '!.env.*' $$'\u2014' $(ROOT); then \
	  echo "Unicode em dash is not allowed"; exit 1; \
	fi
	cd $(ROOT) && $(CARGO) fmt --check
	cd $(ROOT) && $(CARGO) clippy --workspace --all-targets -- -D warnings

format:
	cd $(ROOT) && $(CARGO) fmt

## Requires `cargo install cargo-audit`.
audit:
	cd $(ROOT) && $(CARGO) audit

## Requires `cargo install cargo-deny`.
deny:
	cd $(ROOT) && $(CARGO) deny check
