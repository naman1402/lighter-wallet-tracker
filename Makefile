.PHONY: build test e2e run ui-build ui-run ui-dev ui-test

build:
	cargo fmt
	cargo build

test:
	cargo test

e2e:
	cargo test --locked --test e2e -- --ignored --nocapture

run:
	cargo run --locked

ui/node_modules/.package-lock.json: ui/package.json ui/package-lock.json
	npm --prefix ui ci

ui-build: ui/node_modules/.package-lock.json
	npm --prefix ui run build

ui-run:
	npm --prefix ui run start

ui-dev: ui/node_modules/.package-lock.json
	npm --prefix ui run dev

ui-test: ui/node_modules/.package-lock.json
	npm --prefix ui run typecheck
	npm --prefix ui test
