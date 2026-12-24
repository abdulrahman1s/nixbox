start:
	cargo run --release

dev:
	RUST_LOG=debug cargo run

test:
	cargo test

fmt:
	cargo fmt

lint:
	cargo fmt --check
	cargo clippy --all-targets -- --deny warnings
	cargo clippy --no-default-features --all-targets -- --deny warnings

.PHONY: start dev test fmt lint
