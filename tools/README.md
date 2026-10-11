> **Experimental. Testnet-10 only.**

# feetank tools

- `feetank.rs`: a Rust binary that builds every feetank spend path, signs locally and writes one JSON file per transaction (Borsh hex included). It never prints a key. It also builds the deliberately invalid variants used in the test run, and runs an offline `selftest`.
- `submit1.mjs`: sends one of those files to a synced testnet-10 node (`node submit1.mjs <row.json> <log.jsonl> [replace]`). It refuses a node that is not testnet-10 or not synced.
- `waitage.mjs`: waits until a transaction has left the mempool, then until the DAA score has moved on by `window` plus a margin (`node waitage.mjs <txid> <window> [margin]`).

## Build

1. Check out argent-lang/kcc20-reference at `c8a087117735a1f87c5c6d115fcddeaf2562c784` (it pins Argent `9a9f4b10`, Silverscript v1.0.0 and Rust 1.94.1).
2. Copy `../contracts/feetank.ag` to `contracts/feetank.ag` and `feetank.rs` to `src/bin/feetank/main.rs`.
3. In `Cargo.toml` add a binary and three dependencies:

```toml
[[bin]]
name = "feetank"
path = "src/bin/feetank/main.rs"

[dependencies]
kaspa-addresses = { git = "https://github.com/kaspanet/rusty-kaspa", rev = "a41a333b08848f41bf737b72592e463a6011b8ac" }
borsh = "1.8.1"
serde_json = "1"
```

4. `cargo build --bin feetank`, then `feetank selftest` (no node or key needed). It should report 14 passed and 0 failed.

The tool compiles both `contracts/feetank.ag` and the reference's `contracts/public_mint.ag` each time it runs, so it can build the sponsored hotcell mint in the same transaction. `../generated/Tank.sil` is the Silverscript that Argent generated from the contract, kept here for review.

## Environment

| Variable | Meaning |
| --- | --- |
| `FT_PAYER_KEY` | file with one 64-hex secret: the payer and the cold key (keep it outside any repo) |
| `FT_PAYER_ADDRESS` | its `kaspatest:` P2PK address; the tool refuses a mismatch or a mainnet address |
| `FT_HOT_KEY`, `FT_HOT2_KEY` | files with the hot key and the replacement hot key used by `rekey` |
| `FT_STATE` | JSON state file: current tank output, parameters, payer coin, hotcell minter |
| `FT_OUT` | output folder; each command writes `<label>.json` with the transaction and the `next` state to use if it lands |
| `FT_LABEL` | file label (default: the command name) |
| `FT_RATE` | sompi per gram (default 100) |
| `FT_CAP`, `FT_WINDOW`, `FT_FLOOR`, `FT_MIN_TOPUP`, `FT_SPONSOR_CAP`, `FT_TANK_VALUE` | genesis parameters (defaults: 1 tKAS, 300 DAA, 1 tKAS, 1 tKAS, 0.2 tKAS, 4 tKAS) |
| `FT_NEW_CAP` | cap after `rekey` (default: half the old one) |
| `FT_GOOD_SIGNER`, `FT_BAD_SIGNER` | for `bad-signer`: who builds the draw and who re-signs it |
| `KASPA_WASM`, `FT_URL` | for the `.mjs` scripts: path to the kaspa-wasm32-sdk `kaspa.js`, and the wRPC Borsh URL of your node |

## Commands

`genesis <funding-file>`, `draw <sompi> [hot|hot2|cold]`, `topup <sompi>`, `sponsor`, `rekey`, `close`, and the invalid variants `bad-cap`, `bad-signer`, `bad-pocket`, `bad-nocov`, `bad-topup`, `bad-close`.

Use the `next` state only after the node has accepted the transaction and it has really landed. The test run showed that a replacement your node accepted can still lose to the original.

`sponsor` mints one hotcell unit into the live hotcell family (continue mode), so the state file needs the current hotcell minter output and its remaining allowance. The hotcell repo's own tool now has the same continue mode (`HC_CONTINUE`).
