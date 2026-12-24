# Inside `nix develop`, which has the compiler and the libraries.

start:
	cargo run --release

dev:
	RUST_LOG=debug cargo run

test:
	cargo test
	cargo test --no-default-features

fmt:
	cargo fmt

lint:
	cargo fmt --check
	cargo clippy --all-targets -- --deny warnings
	cargo clippy --no-default-features --all-targets -- --deny warnings
	actionlint

# These two need nothing but Nix.
build:
	nix build

check:
	nix flake check --print-build-logs

.PHONY: start dev test fmt lint build check
