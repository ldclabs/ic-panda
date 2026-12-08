BUILD_ENV := rust
DMSG_PACKAGES := -p dmsg_user -p dmsg_commerce -p dmsg_wallet -p dmsg_wallet_hub
DMSG_CARGO_WASM_DIR = $(shell cargo metadata --no-deps --format-version 1 | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')/wasm32-unknown-unknown/release

.PHONY: build-wasm build-did build-declarations build-dmsg test-dmsg local-network

lint:
	@cargo fmt --check
	@cargo clippy --all-targets --all-features

fix:
	@cargo clippy --fix --workspace --tests
	@cargo fmt

test:
	@cargo test --workspace -- --nocapture

# cargo install ic-wasm
build-wasm:
	cargo build --release --target wasm32-unknown-unknown -p dmsg_auth
	cargo build --release --target wasm32-unknown-unknown -p dmsg_cose
	cargo build --release --target wasm32-unknown-unknown -p dmsg_directory
	cargo build --release --target wasm32-unknown-unknown -p dmsg_handle
	cargo build --release --target wasm32-unknown-unknown -p membership
	cargo build --release --target wasm32-unknown-unknown $(DMSG_PACKAGES) -p ic_delegation_store -p ic_name_identity -p ic_panda_luckypool -p ic_signin_with

build-dmsg:
	cargo build --locked --release --target wasm32-unknown-unknown -p dmsg_auth
	cargo build --locked --release --target wasm32-unknown-unknown -p dmsg_cose
	cargo build --locked --release --target wasm32-unknown-unknown -p dmsg_directory
	cargo build --locked --release --target wasm32-unknown-unknown -p dmsg_handle
	cargo build --locked --release --target wasm32-unknown-unknown -p membership
	cargo build --locked --release --target wasm32-unknown-unknown $(DMSG_PACKAGES)
	@set -e; for canister in dmsg_auth dmsg_user dmsg_handle dmsg_cose dmsg_directory membership dmsg_commerce dmsg_wallet dmsg_wallet_hub; do candid-extractor "$(DMSG_CARGO_WASM_DIR)/$$canister.wasm" > "src/$$canister/$$canister.did"; done

test-dmsg:
	bash scripts/test-dmsg.sh

# cargo install candid-extractor
build-did:
	@set -e; for canister in dmsg_auth dmsg_user dmsg_handle dmsg_cose dmsg_directory membership dmsg_commerce dmsg_wallet dmsg_wallet_hub; do candid-extractor "$(DMSG_CARGO_WASM_DIR)/$$canister.wasm" > "src/$$canister/$$canister.did"; done
	candid-extractor target/wasm32-unknown-unknown/release/ic_delegation_store.wasm > src/ic_delegation_store/ic_delegation_store.did
	candid-extractor target/wasm32-unknown-unknown/release/ic_name_identity.wasm > src/ic_name_identity/ic_name_identity.did
	candid-extractor target/wasm32-unknown-unknown/release/ic_panda_luckypool.wasm > src/ic_panda_luckypool/ic_panda_luckypool.did
	candid-extractor target/wasm32-unknown-unknown/release/ic_signin_with.wasm > src/ic_signin_with/ic_signin_with.did
	$(MAKE) build-declarations

# Frontend bindings in src/declarations, from src/*/*.did and candid/*.did
build-declarations:
	node scripts/generate-declarations.mjs

# A fresh local network with the canisters at their mainnet IDs
local-network:
	icp network start -d
	node scripts/link-local-canisters.mjs
