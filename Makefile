# The test suites, in the order a change should meet them. `make test` stops at the first failure.
#   test-rust     cargo test
#   test-scripts  stdlib unittest for the repo's helper and judge scripts (scripts/, judges/)
#   test-pins     the recorded tree hash of every adapter in adapters/ (`gruesight adapter check`): about 10 seconds, needs the network, builds no game
#   lint          cargo fmt --check && cargo clippy --all-targets -- -D warnings (not part of `make test`)
#   clean         removes target/. The tests leave read-only snapshot caches under target/tmp, which a plain `rm -rf` or `cargo clean` cannot delete, so they are made writable first.

.PHONY: test test-rust test-scripts test-pins lint clean

test:
	$(MAKE) test-rust && $(MAKE) test-scripts && $(MAKE) test-pins

test-rust:
	cargo test

test-scripts:
	python3 -m unittest discover -s scripts -p 'test_*.py'
	python3 -m unittest discover -s judges -p 'test_*.py'

test-pins:
	cargo build --release -q
	target/release/gruesight adapter check

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

clean:
	@if [ -d target/tmp ]; then chmod -R u+w target/tmp; fi
	cargo clean
