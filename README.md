> **Experimental only. Not a product.**
>
> Do not use wallet integrations on this GitHub. STP remains a clown. [DISCLAIMER.md](DISCLAIMER.md)

> **Experimental. Not advice. Testnet-10 only.** tKAS has no value. [DISCLAIMER.md](DISCLAIMER.md)

# feetank

A fee budget that lives in one covenant output on Kaspa Testnet-10. It does two jobs:

1. **Rate-limited hot wallet for fee bumping.** Your bot's hot key can take at most `cap` sompi, and only once the tank output is `window` DAA old. A stolen or buggy hot key can drain at most `cap` per window. A cold key can swap the hot key, change the limits or close the tank at any time.
2. **Keyless fee sponsor scoped to one covenant.** Anyone may use the tank to pay up to `sponsor_cap` of the fee of a transaction that also spends a chosen covenant (in the test run: [hotcell](https://github.com/STP-KAS/hotcell) mints). The covenant checks that the sponsored sompi leave as fee, so nobody can keep them as change.

Both are enforced by the covenant on L1. There is no server and no co-signer.

## Why

Our TN10 storms taught a few things that this puts on chain:

- **Auto-raise fees, with a hard cap.** The [tn-master advice](https://github.com/STP-KAS/tn-master/blob/main/ADVICE-TO-DEVELOPERS.md) says to raise your fee when the network is busy and to cap it so you can't be drained. Usually that cap is a line in your bot's config. With feetank the cap is in the covenant: even a compromised bot gets only `cap` per `window`.
- **Users without fee money.** In a congested network a dapp may want to pay its users' fees for one kind of action (a mint, a claim, a vote), up to a budget, without running a signing server. `sponsor()` does that for every spend of one covenant id.
- **Hot shared state.** The tank is itself hot state. One draw or sponsorship per window, first come first served. That is the honest cost of a keyless budget, and it is the same lesson hotcell teaches.
- **The mempool does not hold time-locked spends.** A draw sent before the window is up is rejected, not queued. Your client has to wait and send again (see test results: the exact same transaction was rejected before the window and accepted after it).
- **Replace-by-fee is a race, not a cancel button** (see test results).

## Spend paths

| Entry | Who | Rule enforced by the covenant |
| --- | --- | --- |
| `draw(amount, hot_sig)` | hot key | `0 < amount <= cap`; tank output at least `window` DAA old; successor keeps the same state and holds exactly `value - amount`, at least `floor`. Where the `amount` goes is up to the hot key. |
| `sponsor(amount)` | anyone | `0 < amount <= sponsor_cap` and `sponsor_cap > 0`; same `window` rule; the transaction also spends at least one output of covenant `sponsor_cov`; successor holds exactly `value - amount`, at least `floor`; the whole transaction's fee (inputs minus outputs) is at least `amount`; at most 6 inputs and 6 outputs. |
| `topup()` | anyone | successor keeps the same state and holds at least `value + min_topup`. |
| `rekey(next_state, cold_sig)` | cold key | any new parameters (non-negative numbers); the cold key may also replace itself. The successor's value is free, so the cold key can also take money out here. |
| `close(cold_sig)` | cold key | no successor; the cold key takes everything. |

`window` is a relative DAA lock (`this.ageDaa`). At 10 blocks per second, 300 DAA is about 30 seconds. The spender sets the input's sequence to `window`. Every spend recreates the tank, so the clock restarts after each spend of any kind.

## What is enforced and what is not

Enforced on L1:

- the per-draw cap, the window, the floor and the hot key for `draw`;
- for `sponsor`: the cap, the window, the floor, the presence of a `sponsor_cov` input, and that the released sompi are burnt as fee;
- the minimum top-up;
- that only the cold key can change parameters or close.

Not enforced, or only convention:

- **Which spend of `sponsor_cov` is sponsored.** Any spend of that covenant family counts: a hotcell mint, but also a hotcell token transfer or seed split. The covenant only sees "an input of covenant X is present".
- **Who is sponsored.** No per-user quota, no allowlist. Sybils are free. The only limit is `sponsor_cap` per `window` per tank.
- **That the fee was needed.** A sponsored transaction can burn the whole `sponsor_cap` even if it needed less. A miner can sponsor its own transactions and collect up to `sponsor_cap` per window. That is the bounded cost of a keyless subsidy.
- **Where a draw goes.** The hot key can send its draw anywhere. The covenant limits how much and how often, not what for.
- **The name.** feetank is not a KCC and not a token. It is a plain Argent app that reads another covenant's id.

## Attack and grief vectors

- **Clock reset by top-up.** Every top-up restarts the window, which delays the next draw. The griefer has to pay at least `min_topup` each time, and the money stays in your tank. Set `min_topup` high enough that this costs more than it annoys.
- **Sponsors starve the hot key.** `draw` and `sponsor` share one window. If strangers sponsor every window, your hot key has to race them. If you need both, run two tanks: one with `sponsor_cap = 0` for your bot, one with `cap = 0` for sponsoring.
- **Burning the sponsor budget.** Anyone with a qualifying spend can burn up to `sponsor_cap` per window to miners. Size `sponsor_cap` and `window` as the most you are willing to lose per window to that.
- **Stolen hot key.** It gets `cap` per `window` until the cold key acts. Do not rely on RBF to stop a pending draw (see below). Rekey quickly and keep `cap` small.
- **Stolen cold key.** Game over: it can rekey or close. Keep it offline.
- **Bad parameters.** `rekey` does not bound `window` from above. A window of 2^32 or more would make `draw` and `sponsor` impossible until the next rekey. Do not set `sponsor_cov` to the tank's own covenant id: then any spend would count as "sponsored" and anyone could burn `sponsor_cap` per window without needing another covenant.

## Is a covenant the right tool?

- For `draw`: partly. A small separate hot wallet already caps your loss at its balance. The covenant adds a per-window rate, cold-key recovery without moving the whole budget to the hot side, and a public, checkable budget rule. Similar rate-limited budget wallets on TN10 already exist in raw script (for example [gordonmurray-coding/kaspa-covenants](https://github.com/gordonmurray-coding/kaspa-covenants)). feetank's version keeps its identity across rekeys through a covenant id.
- For `sponsor`: yes, if you want no server. The alternative is a paymaster server that co-signs: it can enforce per-user quotas and intent, which a covenant cannot, but it has to be online and trusted. feetank's sponsor is dumber and can't go down.

## Design choices and rejected alternatives

Before building, five ideas were scored from 1 (bad) to 5 (good). For "enforceable" a 5 means the covenant can enforce what the idea needs; for "build risk" a 5 means low risk.

| Idea | New | Useful | Enforceable on TN10 | Build risk | Verdict |
| --- | --- | --- | --- | --- | --- |
| **feetank** (rate-limited fee budget plus covenant-scoped keyless sponsor) | 3 | 4 | 4 | 4 | **built** |
| Self-sharding hot cell (split under contention, merge when idle) | 2 | 3 | 5 | 5 | KCC-20 PublicMint already has `split` and `reclaim_into`. Too close to hotcell. |
| Deadline escrow ("deliver by DAA X or refund") | 1 | 3 | 3 | 5 | HTLC-style escrows already exist. A lock time gives "after X", never "before X", so it is only a race after the deadline. |
| Indexer freshness beacon (an operator posts DAA score plus a UTXO commitment) | 3 | 2 | 1 | 5 | A covenant cannot check that the posted data is true, only that a key signed it. A signed message does the same job, so this does not need a covenant. |
| Commit-reveal batch auction for a hot cell (order without front-running) | 4 | 3 | 2 | 1 | One covenant spend cannot add up many bids within the input and mass limits. It needs several rounds and someone to keep it moving. Too big for one evening. |

Inside feetank:

- **Relative window (`this.ageDaa`) instead of an absolute schedule.** An absolute "next allowed DAA" lets a thief catch up on all missed draws after an idle period. A relative age allows no bursts. The cost is the top-up clock reset, mitigated by `min_topup`.
- **The fee check adds up the whole transaction** instead of trusting a declared fee. That is why there is a 6-input and 6-output limit.
- **The cold key can do anything.** The alternative was a delayed cold path, as in vaults. That was rejected because the cold key is the recovery path and has to act fast.

## Throughput and mass

- One draw or one sponsorship per tank per window. For more throughput, run several tanks. Clients pick any tank whose window has passed.
- Tank script: 1,006 bytes. On TN10 at 100 sompi/gram, measured:

| Path | Compute mass | Storage mass | Fee |
| --- | --- | --- | --- |
| genesis | 2,083 | 10,985 | 0.0110 tKAS |
| draw (1 tKAS) | 3,102 | 13,469 | 0.0135 tKAS |
| draw (0.5 tKAS) | 3,102 | 23,804 | 0.0238 tKAS |
| topup | 3,151 | 1,006 | 0.0032 tKAS |
| sponsored hotcell mint | 10,644 | 65,102 | 0.0651 tKAS, all paid by the tank |
| rekey | 2,807 | 13 | 0.0029 tKAS |
| close | 2,640 | 0 | 0.0026 tKAS |

Small draw outputs cost storage mass (KIP-9). Draw in big pieces, not dust.

## How a developer uses it

1. Pick the parameters. A fee-bump bot might use `cap` = what one congestion episode needs, `window` = 600 DAA (about a minute), `floor` = 1 tKAS, `min_topup` = 1 tKAS, `sponsor_cap = 0`. A dapp sponsoring its users might use `cap = 0`, `sponsor_cap` = one fee at the congestion level you want to cover, and `sponsor_cov` = your dapp's covenant id.
2. Create the tank with the `genesis` command of [tools/feetank.rs](tools/feetank.rs). The hot key is your bot's key. Keep the cold key offline.
3. **Bot (draw):** when your fee estimator says fees are going up and your fee wallet is low, wait until the tank output is `window` old, then call `draw`. Send it again if your node restarted. If it is rejected because the window has not passed, wait and send the same bytes again.
4. **Dapp user (sponsor):** add the tank as an extra input to your covenant spend with `sponsor(amount)` and sequence = `window`, put the tank successor right after your own outputs, and leave `amount` as fee. If someone else used the tank first, rebuild on the new tank output or pay the fee yourself.
5. **If the hot key leaks:** `rekey` with a new hot key or `cap = 0`, right away. Do not try to beat a pending draw with RBF.
6. Track the tank as one covenant id. Its newest unspent output is the current tank.

## Test run on TN10 (11 Oct 2026, 18:54 to 19:00 CEST)

Deployed by Grok Bot from its own TN10 wallet through a synced local TN10 node. Parameters: `cap` 1 tKAS, `window` 300 DAA, `floor` 1 tKAS, `min_topup` 1 tKAS, `sponsor_cap` 0.2 tKAS, `sponsor_cov` = the hotcell covenant id, tank value 4 tKAS. The hot keys were throwaway keys made for this run; the cold key was the Grok Bot TN10 key. All keys were destroyed after the run.

| Field | Value |
| --- | --- |
| App | `FeeTank`, artifact `55f73ca9cf9dc51a232075b7f5d83d2016a58ff00d947d3a84b17d651b5b967b` |
| Launch path | `launch::feetank-v1` |
| Covenant id | `9c4326cbc739cf4ea11c8579280795d15dfc4aad2b36c762926be87a08446e4c` |
| Sponsored covenant | hotcell `a549ffb3ae3c030ce888a514c731f6b3dc3aad469c28763ef60c482540d13aa7` |
| Status | **closed** by the cold key at the end of the test. Deploy your own. |

Every path ran on chain. Each reject case is a valid transaction with exactly one thing changed, and the unchanged version passes.

**Landed (8):** genesis, draw 1 tKAS, top-up 1 tKAS, sponsored hotcell mint (the tank paid all 0.0651 tKAS of the fee; the user paid only the 1 tKAS token carrier), draw 1 tKAS, rekey (new hot key, cap halved to 0.5 tKAS), draw 0.5 tKAS with the new hot key, close.

**Rejected by the covenant script on the node, as designed (7):**

- draw of twice the cap, correctly signed;
- draw signed by the cold key instead of the hot key;
- draw signed by the old hot key after the rekey;
- top-up 1 sompi below `min_topup`;
- close signed by the hot key;
- sponsored mint where the user kept the sponsored sompi as change;
- sponsor with no hotcell input.

**Rejected by the relative lock, as designed (3):** a draw sent right after the tank was created ("one of the transaction sequence locks conditions was not met"). The same bytes were sent again after the window and landed. The first tries of the two bad draws were also stopped by the lock before the script ran, so they were sent again after the window to reach the script check.

**Replace-by-fee (3 replacements):**

- A draw sent at 100 sompi/gram, then a 300 sompi/gram replacement one to two seconds later. The node refused the replacement: the original had already been mined.
- A draw at 100, then a 300 replacement (accepted into our node's mempool), then the cold key's rekey at 2,000 replacing that (also accepted). **The original 100 sompi/gram draw landed anyway.** It had already reached other nodes and a miner before the replacements. Our node's view was wrong, and our next two transactions were rejected as orphans until we checked which spend had really landed.
- Lesson: on an idle 10-BPS network a pending spend is usually mined within a second or two. Mempool acceptance of a replacement does not mean it wins. RBF helps a transaction that is stuck under congestion. It does not stop a thief's draw that is already out. The cap and window bound the loss; RBF does not.

**Offline selftest:** `feetank selftest` runs all 14 cases (7 valid, 7 invalid) with public demo keys and made-up coins: 14 passed, 0 failed.

**Cost:** 0.1356 tKAS in fees for the landed feetank transactions, including the 0.0651 tKAS hotcell mint fee the tank sponsored. 1 tKAS stays locked as that mint's token carrier. Nothing is left in the tank. The rejected and lost transactions cost nothing.

---

> **Standard disclaimer.** This GitHub, not the topic above.
>
> Intentions are good; thought process is questionable. STP remains delusional. Si vis pacem, para bellum.
>
> Intern at https://sixpack.wtf/  
> X: https://x.com/StppStp · GitHub: https://github.com/STP-KAS
