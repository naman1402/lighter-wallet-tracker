.PHONY: build test

build:
	cargo fmt
	cargo build

test:
	cargo test
