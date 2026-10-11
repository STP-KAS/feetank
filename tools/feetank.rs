//! feetank tool: builds every feetank spend path for testnet-10 drills.
//!
//! Each command builds ONE transaction (or one deliberately invalid
//! transaction for the reject cases) and writes it to `$FT_OUT/<label>.json`
//! together with the state the caller should adopt if the node accepts it.
//! Keys are read from mode-600 files named in env vars and are never printed.
//!
//! Commands:
//!   genesis <funding-file>   create the tank
//!   draw <sompi> [hot|hot2|cold-as-hot]  hot-key draw (one per window)
//!   topup <sompi>            anyone adds sompi
//!   sponsor                  a hotcell mint whose fee the tank pays
//!   rekey                    cold key swaps in the second hot key and a new cap
//!   close                    cold key takes everything
//!   bad-cap | bad-signer | bad-pocket | bad-nocov | bad-topup | bad-close
//!                            invalid variants the covenant must reject

use std::cell::RefCell;
use std::fs;
use std::str::FromStr;

use argent::artifact::Artifact;
use argent::build_file;
use argent_runtime::{
    ArtifactBundle, ArtifactValue, CovenantOutput, EntryCall, InputSigScript, TxBuilder, TxContext, args,
    execute_input_with_covenants, state,
};
use kaspa_addresses::{Address, Prefix, Version};
use kaspa_consensus_core::hashing::sighash::{SigHashReusedValuesUnsync, calc_schnorr_signature_hash};
use kaspa_consensus_core::hashing::sighash_type::SIG_HASH_ALL;
use kaspa_consensus_core::mass::MassCalculator;
use kaspa_consensus_core::tx::{
    CovenantBinding, MutableTransaction, ScriptPublicKey, Transaction, TransactionId, TransactionOutpoint, UtxoEntry,
};
use kaspa_consensus_core::Hash;
use secp256k1::{Keypair, Message, Secp256k1, SecretKey};
use serde_json::{Value, json};

type R<T> = Result<T, Box<dyn std::error::Error>>;
type St = std::collections::BTreeMap<String, ArtifactValue>;

const KAS: u64 = 100_000_000;
const LAUNCH_PATH: &str = "launch::feetank-v1";
const HOTCELL_APP: &str = "kcc20_public_mint";
const STORAGE_LIMIT: u64 = 500_000;

struct Coin {
    outpoint: TransactionOutpoint,
    entry: UtxoEntry,
}

struct Ready {
    tx: Transaction,
    entries: Vec<UtxoEntry>,
    storage: u64,
    compute: u64,
    transient: u64,
    fee: u64,
}

#[derive(Clone)]
struct Params {
    hot: [u8; 32],
    cold: [u8; 32],
    cap: i64,
    window: i64,
    floor: i64,
    min_topup: i64,
    sponsor_cap: i64,
    sponsor_cov: [u8; 32],
}

impl Params {
    fn state(&self) -> St {
        state! {
            hot: self.hot.to_vec(),
            cold: self.cold.to_vec(),
            cap: self.cap,
            window: self.window,
            floor: self.floor,
            min_topup: self.min_topup,
            sponsor_cap: self.sponsor_cap,
            sponsor_cov: self.sponsor_cov.to_vec()
        }
    }
    fn json(&self) -> Value {
        json!({"hot": hex(&self.hot), "cold": hex(&self.cold), "cap": self.cap, "window": self.window,
               "floor": self.floor, "minTopup": self.min_topup, "sponsorCap": self.sponsor_cap,
               "sponsorCov": hex(&self.sponsor_cov)})
    }
    fn from_json(v: &Value) -> R<Self> {
        Ok(Self {
            hot: arr32(s(v, "hot")?)?,
            cold: arr32(s(v, "cold")?)?,
            cap: i(v, "cap")?,
            window: i(v, "window")?,
            floor: i(v, "floor")?,
            min_topup: i(v, "minTopup")?,
            sponsor_cap: i(v, "sponsorCap")?,
            sponsor_cov: arr32(s(v, "sponsorCov")?)?,
        })
    }
}

struct Ctx {
    payer: Keypair,
    payer_pub: [u8; 32],
    out: String,
    rate: u64,
    state: Value,
}

fn main() -> R<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cmd = argv.first().cloned().ok_or("usage: feetank <cmd> [args]")?;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let tank_art = build_file(root.join("contracts/feetank.ag"), root.join("build/feetank"))?;
    let mint_art = build_file(root.join("contracts/public_mint.ag"), root.join("build/public-mint"))?;
    if cmd == "info" {
        println!("tank app {} artifact {}", tank_art.app, tank_art.id);
        println!("hotcell app {} artifact {}", mint_art.app, mint_art.id);
        return Ok(());
    }
    if cmd == "selftest" {
        return selftest(&tank_art, &mint_art);
    }
    let (payer, payer_pub) = load_key("FT_PAYER_KEY", Some("FT_PAYER_ADDRESS"))?;
    let out = std::env::var("FT_OUT").map_err(|_| "FT_OUT")?;
    fs::create_dir_all(&out)?;
    let rate = std::env::var("FT_RATE").ok().map(|v| v.parse()).transpose()?.unwrap_or(100u64);
    let state_path = std::env::var("FT_STATE").map_err(|_| "FT_STATE")?;
    let state: Value = serde_json::from_str(&fs::read_to_string(&state_path)?)?;
    let ctx = Ctx { payer, payer_pub, out, rate, state };
    let bundle = ArtifactBundle::new(&tank_art)?.with_app(HOTCELL_APP, &mint_art)?;
    let builder = TxBuilder::from_bundle(&bundle)?;
    let label = std::env::var("FT_LABEL").unwrap_or_else(|_| cmd.clone());
    run_cmd(&ctx, &builder, &label, &cmd, &argv)
}

fn run_cmd(ctx: &Ctx, builder: &TxBuilder<'_>, label: &str, cmd: &str, argv: &[String]) -> R<()> {
    let arg1 = argv.get(1).cloned();
    match cmd {
        "genesis" => genesis(ctx, builder, label, arg1.ok_or("funding file")?),
        "draw" => {
            let amount: u64 = arg1.ok_or("amount")?.parse()?;
            let signer = argv.get(2).cloned().unwrap_or_else(|| "hot".into());
            let seq = std::env::var("FT_SEQ").ok().map(|v| v.parse()).transpose()?;
            let (ready, _sig) = draw(ctx, builder, amount, &signer, seq)?;
            let mut next = after_tank(ctx, &ready, 0, None)?;
            push_payout(&mut next, &ready.tx, 1)?;
            emit(ctx, label, "draw", "accept", &ready, "ok", next)
        }
        "topup" => {
            let amount: u64 = arg1.ok_or("amount")?.parse()?;
            let ready = topup(ctx, builder, amount, 0)?;
            let next = after_tank(ctx, &ready, 0, Some(1))?;
            emit(ctx, label, "topup", "accept", &ready, "ok", next)
        }
        "sponsor" => {
            let (ready, _) = sponsor(ctx, builder)?;
            let mut next = after_tank(ctx, &ready, 2, Some(3))?;
            let h = ctx.state["hotcell"].clone();
            let remaining = i(&h, "remaining")? - 1;
            next["hotcell"] = json!({"cov": h["cov"], "txid": ready.tx.id().to_string(), "index": 0,
                "value": ready.tx.outputs[0].value, "script": hex(ready.tx.outputs[0].script_public_key.script()),
                "remaining": remaining, "owner": h["owner"], "extension": h["extension"]});
            emit(ctx, label, "sponsor", "accept", &ready, "ok", next)
        }
        "rekey" => {
            let ready = rekey(ctx, builder)?;
            let mut next = after_tank(ctx, &ready, 0, None)?;
            next["params"] = rekeyed(ctx)?.json();
            emit(ctx, label, "rekey", "accept", &ready, "ok", next)
        }
        "close" => {
            let (ready, _) = close(ctx, builder)?;
            let mut next = ctx.state.clone();
            next["closed"] = json!(true);
            push_payout(&mut next, &ready.tx, 0)?;
            emit(ctx, label, "close", "accept", &ready, "ok", next)
        }
        "bad-cap" => bad_cap(ctx, builder, label),
        "bad-signer" => bad_signer(ctx, builder, label),
        "bad-pocket" => bad_pocket(ctx, builder, label),
        "bad-nocov" => bad_nocov(ctx, builder, label),
        "bad-topup" => bad_topup(ctx, builder, label),
        "bad-close" => bad_close(ctx, builder, label),
        _ => Err(format!("unknown command {cmd}").into()),
    }
}

fn push_payout(next: &mut Value, tx: &Transaction, index: u32) -> R<()> {
    let mut paid = next.get("payouts").cloned().unwrap_or_else(|| json!([]));
    paid.as_array_mut().ok_or("payouts")?.push(coin_json(tx, index));
    next["payouts"] = paid;
    Ok(())
}

/// Offline run of every path with public demo keys and synthetic coins. No node, no real keys.
fn selftest(tank_art: &Artifact, mint_art: &Artifact) -> R<()> {
    let dir = std::env::temp_dir().join(format!("feetank-selftest-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    let demo = |seed: u8| -> R<(Keypair, [u8; 32], String)> {
        let key = Keypair::from_secret_key(&Secp256k1::new(), &SecretKey::from_slice(&[seed; 32])?);
        let path = dir.join(format!("demo-{seed:02x}.key"));
        fs::write(&path, hex(&[seed; 32]))?;
        Ok((key, key.x_only_public_key().0.serialize(), path.to_string_lossy().into_owned()))
    };
    let (payer, payer_pub, _) = demo(0xc0)?;
    let (_, _, hot_path) = demo(0xa1)?;
    let (_, _, hot2_path) = demo(0xa2)?;
    // SAFETY: single-threaded CLI; the variables only point at the demo key files above.
    unsafe {
        std::env::set_var("FT_HOT_KEY", &hot_path);
        std::env::set_var("FT_HOT2_KEY", &hot2_path);
    }
    let bundle = ArtifactBundle::new(tank_art)?.with_app(HOTCELL_APP, mint_art)?;
    let builder = TxBuilder::from_bundle(&bundle)?;
    // A synthetic hotcell minter (real PublicMint script, made-up outpoint and covenant id).
    let hot_cov = Hash::from_bytes([0x5c; 32]);
    let ext = [0x7c; 32];
    let minter_state: St = state! { remaining: 1000i64, mint_amount: 1i64, owner: payer_pub.to_vec(), extension_commitment: ext.to_vec() };
    let minter_utxo = builder.covenant_utxo(format!("{HOTCELL_APP}::PublicMint").as_str(), minter_state, KAS, 0, false, Some(hot_cov))?;
    let fund_txid = TransactionId::from_bytes([0xf0; 32]);
    let funding = dir.join("funding.txt");
    fs::write(&funding, format!("txid={fund_txid}\nindex=0\namount={}\ncoinbase=0\nblockDaa=0\nscript={}\n", 10 * KAS, hex(p2pk(&payer_pub).script())))?;
    let mut state = json!({"hotcell": {"cov": hot_cov.to_string(), "txid": TransactionId::from_bytes([0xe0; 32]).to_string(), "index": 0,
        "value": KAS, "script": hex(minter_utxo.script_public_key.script()), "remaining": 1000, "owner": hex(&payer_pub), "extension": hex(&ext)}});
    let steps: &[(&str, &str, &[&str], &[(&str, &str)])] = &[
        ("genesis", "genesis", &[], &[]),
        ("bad-cap", "bad-cap", &[], &[]),
        ("bad-signer", "bad-signer", &[], &[]),
        ("bad-topup", "bad-topup", &[], &[]),
        ("bad-close", "bad-close", &[], &[]),
        ("draw1", "draw", &["100000000"], &[]),
        ("topup1", "topup", &["100000000"], &[]),
        ("bad-pocket", "bad-pocket", &[], &[]),
        ("bad-nocov", "bad-nocov", &[], &[]),
        ("sponsor", "sponsor", &[], &[]),
        ("rekey", "rekey", &[], &[]),
        ("bad-oldhot", "bad-signer", &[], &[("FT_GOOD_SIGNER", "hot2"), ("FT_BAD_SIGNER", "hot")]),
        ("draw2", "draw", &["50000000", "hot2"], &[]),
        ("close", "close", &[], &[]),
    ];
    let (mut pass, mut fail) = (0, 0);
    for (label, cmd, extra, vars) in steps {
        for (k, v) in vars.iter() {
            unsafe { std::env::set_var(k, v) };
        }
        let mut argv = vec![cmd.to_string()];
        if *cmd == "genesis" {
            argv.push(funding.to_string_lossy().into_owned());
        }
        argv.extend(extra.iter().map(|s| s.to_string()));
        let ctx = Ctx { payer, payer_pub, out: dir.to_string_lossy().into_owned(), rate: 100, state: state.clone() };
        let result = run_cmd(&ctx, &builder, label, cmd, &argv);
        for (k, _) in vars.iter() {
            unsafe { std::env::remove_var(k) };
        }
        let row: Value = match result {
            Ok(()) => serde_json::from_str(&fs::read_to_string(dir.join(format!("{label}.json")))?)?,
            Err(e) => { println!("FAIL {label}: build error {e}"); fail += 1; continue; }
        };
        let ok = match row["expect"].as_str() {
            Some("accept") => row["local"] == "ok",
            _ => row["local"].as_str().is_some_and(|l| l.starts_with("reject")),
        };
        if ok { pass += 1 } else { fail += 1 }
        println!("{} {label}", if ok { "PASS" } else { "FAIL" });
        if row["expect"] == "accept" {
            state = row["next"].clone();
        }
    }
    fs::remove_dir_all(&dir)?;
    println!("selftest: {pass} passed, {fail} failed");
    if fail > 0 { Err("selftest failed".into()) } else { Ok(()) }
}

// ---------- valid paths ----------

fn genesis(ctx: &Ctx, builder: &TxBuilder<'_>, label: &str, funding: String) -> R<()> {
    let coin = load_funding(&funding, &ctx.payer_pub)?;
    let hot = load_key("FT_HOT_KEY", None)?.1;
    let p = Params {
        hot,
        cold: ctx.payer_pub,
        cap: env_i("FT_CAP", KAS as i64)?,
        window: env_i("FT_WINDOW", 300)?,
        floor: env_i("FT_FLOOR", KAS as i64)?,
        min_topup: env_i("FT_MIN_TOPUP", KAS as i64)?,
        sponsor_cap: env_i("FT_SPONSOR_CAP", 20_000_000)?,
        sponsor_cov: arr32(s(&ctx.state["hotcell"], "cov")?)?,
    };
    let tank_value = env_i("FT_TANK_VALUE", 4 * KAS as i64)? as u64;
    let payer = ctx.payer;
    let ready = fit_fee(ctx.rate, |fee| {
        let change = coin.entry.amount.checked_sub(tank_value).and_then(|v| v.checked_sub(fee)).ok_or("change")?;
        let tx = builder.build(
            &TxContext::new()
                .input(coin.outpoint, coin.entry.clone(),
                    InputSigScript::with_transaction(move |tx, index| p2pk_signature(&sign(tx, index, &payer))), 0)
                .actor_genesis_output(0, LAUNCH_PATH, "Tank", p.state(), tank_value)
                .output(p2pk(&ctx.payer_pub), None, change),
        )?;
        commit(tx, vec![coin.entry.clone()])
    })?;
    let cov = CovenantOutput::from_tx(&ready.tx, 0)?;
    let mut next = ctx.state.clone();
    next["tankCov"] = json!(cov.covenant_id.to_string());
    next["tank"] = tank_json(&ready.tx, 0);
    next["params"] = p.json();
    next["payer"] = coin_json(&ready.tx, 1);
    emit(ctx, label, "genesis", "accept", &ready, "ok", next)
}

fn tank_coin(ctx: &Ctx) -> R<(CovenantOutput, Params)> {
    let t = &ctx.state["tank"];
    let cov = Hash::from_str(s(&ctx.state, "tankCov")?)?;
    let spk = ScriptPublicKey::from_vec(0, hex_decode(s(t, "script")?)?);
    let value = u(t, "value")?;
    Ok((
        CovenantOutput {
            index: u(t, "index")? as u32,
            covenant_id: cov,
            outpoint: TransactionOutpoint::new(TransactionId::from_str(s(t, "txid")?)?, u(t, "index")? as u32),
            utxo: UtxoEntry::new(value, spk, 0, false, Some(cov)),
        },
        Params::from_json(&ctx.state["params"])?,
    ))
}

fn payer_coin(ctx: &Ctx) -> R<Coin> {
    let p = &ctx.state["payer"];
    Ok(Coin {
        outpoint: TransactionOutpoint::new(TransactionId::from_str(s(p, "txid")?)?, u(p, "index")? as u32),
        entry: UtxoEntry::new(u(p, "value")?, p2pk(&ctx.payer_pub), 0, false, None),
    })
}

fn signer_key(ctx: &Ctx, who: &str) -> R<Keypair> {
    Ok(match who {
        "hot" => load_key("FT_HOT_KEY", None)?.0,
        "hot2" => load_key("FT_HOT2_KEY", None)?.0,
        "cold" => ctx.payer,
        _ => return Err("signer".into()),
    })
}

fn draw(ctx: &Ctx, builder: &TxBuilder<'_>, amount: u64, who: &str, seq: Option<u64>) -> R<(Ready, Vec<u8>)> {
    let (tank, p) = tank_coin(ctx)?;
    let key = signer_key(ctx, who)?;
    let seq = seq.unwrap_or(p.window as u64);
    let captured = RefCell::new(Vec::new());
    let ready = fit_fee(ctx.rate, |fee| {
        let payout = amount.checked_sub(fee).ok_or("draw below fee")?;
        let call = EntryCall::new("draw").args_with(|tx, index| {
            let sig = sign(tx, index, &key);
            *captured.borrow_mut() = sig.clone();
            args!(amount as i64, sig)
        });
        let tx = builder.build(
            &TxContext::new()
                .actor_input("Tank", p.state(), call, tank.outpoint, tank.utxo.clone(), seq)
                .actor_output("Tank", p.state(), CovenantBinding::new(0, tank.covenant_id), tank.utxo.amount - amount)
                .output(p2pk(&ctx.payer_pub), None, payout),
        )?;
        commit(tx, vec![tank.utxo.clone()])
    })?;
    let sig = captured.into_inner();
    Ok((ready, sig))
}

fn topup(ctx: &Ctx, builder: &TxBuilder<'_>, amount: u64, shave: u64) -> R<Ready> {
    let (tank, p) = tank_coin(ctx)?;
    let coin = payer_coin(ctx)?;
    let payer = ctx.payer;
    fit_fee(ctx.rate, |fee| {
        let change = coin.entry.amount.checked_sub(amount).and_then(|v| v.checked_sub(fee)).ok_or("change")?;
        let tx = builder.build(
            &TxContext::new()
                .actor_input("Tank", p.state(), EntryCall::new("topup"), tank.outpoint, tank.utxo.clone(), 0)
                .input(coin.outpoint, coin.entry.clone(),
                    InputSigScript::with_transaction(move |tx, index| p2pk_signature(&sign(tx, index, &payer))), 0)
                .actor_output("Tank", p.state(), CovenantBinding::new(0, tank.covenant_id), tank.utxo.amount + amount - shave)
                .output(p2pk(&ctx.payer_pub), None, change + shave),
        )?;
        commit(tx, vec![tank.utxo.clone(), coin.entry.clone()])
    })
}

fn hotcell_minter(ctx: &Ctx) -> R<(CovenantOutput, St, St, St, i64)> {
    let h = &ctx.state["hotcell"];
    let cov = Hash::from_str(s(h, "cov")?)?;
    let owner = arr32(s(h, "owner")?)?;
    let ext = arr32(s(h, "extension")?)?;
    let remaining = i(h, "remaining")?;
    let spk = ScriptPublicKey::from_vec(0, hex_decode(s(h, "script")?)?);
    let minter = CovenantOutput {
        index: u(h, "index")? as u32,
        covenant_id: cov,
        outpoint: TransactionOutpoint::new(TransactionId::from_str(s(h, "txid")?)?, u(h, "index")? as u32),
        utxo: UtxoEntry::new(u(h, "value")?, spk, 0, false, Some(cov)),
    };
    let ms = |r: i64| -> St { state! { remaining: r, mint_amount: 1i64, owner: owner.to_vec(), extension_commitment: ext.to_vec() } };
    let token: St = state! { amount: 1i64, owner: ctx.payer_pub.to_vec(), owner_scheme: 0u8, borrow_scheme: 0u8,
        borrow_guard: vec![0u8; 32], extension_commitment: ext.to_vec() };
    Ok((minter, ms(remaining), ms(remaining - 1), token, remaining))
}

/// A hotcell mint (continue mode) whose fee the tank pays. Returns the ready tx and the sponsored amount.
fn sponsor(ctx: &Ctx, builder: &TxBuilder<'_>) -> R<(Ready, u64)> {
    let (tank, p) = tank_coin(ctx)?;
    let coin = payer_coin(ctx)?;
    let (minter, before, after, token, _) = hotcell_minter(ctx)?;
    let payer = ctx.payer;
    let mint_path = format!("{HOTCELL_APP}::PublicMint");
    let kcc_path = format!("{HOTCELL_APP}::KCC20");
    let paid = RefCell::new(0u64);
    let ready = fit_fee(ctx.rate, |fee| {
        let s_amt = fee.min(p.sponsor_cap as u64);
        let user_part = fee - s_amt;
        *paid.borrow_mut() = s_amt;
        let change = coin.entry.amount.checked_sub(KAS).and_then(|v| v.checked_sub(user_part)).ok_or("change")?;
        let mbind = CovenantBinding::new(0, minter.covenant_id);
        let tx = builder.build(
            &TxContext::new()
                .actor_input(mint_path.as_str(), before.clone(), EntryCall::new("mint").args(args!(token.clone())),
                    minter.outpoint, minter.utxo.clone(), 0)
                .actor_input("Tank", p.state(), EntryCall::new("sponsor").args(args!(s_amt as i64)),
                    tank.outpoint, tank.utxo.clone(), p.window as u64)
                .input(coin.outpoint, coin.entry.clone(),
                    InputSigScript::with_transaction(move |tx, index| p2pk_signature(&sign(tx, index, &payer))), 0)
                .actor_output(mint_path.as_str(), after.clone(), mbind, minter.utxo.amount)
                .actor_output(kcc_path.as_str(), token.clone(), mbind, KAS)
                .actor_output("Tank", p.state(), CovenantBinding::new(1, tank.covenant_id), tank.utxo.amount - s_amt)
                .output(p2pk(&ctx.payer_pub), None, change),
        )?;
        commit(tx, vec![minter.utxo.clone(), tank.utxo.clone(), coin.entry.clone()])
    })?;
    let s_amt = paid.into_inner();
    Ok((ready, s_amt))
}

fn rekeyed(ctx: &Ctx) -> R<Params> {
    let mut p = Params::from_json(&ctx.state["params"])?;
    p.hot = load_key("FT_HOT2_KEY", None)?.1;
    p.cap = env_i("FT_NEW_CAP", p.cap / 2)?;
    Ok(p)
}

fn rekey(ctx: &Ctx, builder: &TxBuilder<'_>) -> R<Ready> {
    let (tank, p) = tank_coin(ctx)?;
    let np = rekeyed(ctx)?;
    let cold = ctx.payer;
    fit_fee(ctx.rate, |fee| {
        let ns = np.state();
        let call = EntryCall::new("rekey").args_with(|tx, index| args!(ns.clone(), sign(tx, index, &cold)));
        let tx = builder.build(
            &TxContext::new()
                .actor_input("Tank", p.state(), call, tank.outpoint, tank.utxo.clone(), 0)
                .actor_output("Tank", np.state(), CovenantBinding::new(0, tank.covenant_id),
                    tank.utxo.amount.checked_sub(fee).ok_or("tank below fee")?),
        )?;
        commit(tx, vec![tank.utxo.clone()])
    })
}

fn close(ctx: &Ctx, builder: &TxBuilder<'_>) -> R<(Ready, Vec<u8>)> {
    let (tank, p) = tank_coin(ctx)?;
    let cold = ctx.payer;
    let captured = RefCell::new(Vec::new());
    let ready = fit_fee(ctx.rate, |fee| {
        let call = EntryCall::new("close").args_with(|tx, index| {
            let sig = sign(tx, index, &cold);
            *captured.borrow_mut() = sig.clone();
            args!(sig)
        });
        let tx = builder.build(
            &TxContext::new()
                .actor_input("Tank", p.state(), call, tank.outpoint, tank.utxo.clone(), 0)
                .output(p2pk(&ctx.payer_pub), None, tank.utxo.amount.checked_sub(fee).ok_or("fee")?),
        )?;
        commit(tx, vec![tank.utxo.clone()])
    })?;
    Ok((ready, captured.into_inner()))
}

// ---------- invalid variants (built from a valid tx, then changed) ----------

fn bad_cap(ctx: &Ctx, builder: &TxBuilder<'_>, label: &str) -> R<()> {
    let (_, p) = tank_coin(ctx)?;
    let cap = p.cap as u64;
    let (ready, _) = draw(ctx, builder, cap, "hot", None)?;
    let mut tx = ready.tx.clone();
    // Claim twice the cap: amount argument 2*cap, tank successor shrinks by 2*cap.
    replace_once(&mut tx.inputs[0].signature_script, &num_push(cap as i64), &num_push(2 * cap as i64))?;
    tx.outputs[0].value -= cap;
    tx.outputs[1].value += cap;
    let hot = signer_key(ctx, "hot")?;
    resign_actor(&mut tx, &ready.entries, 0, &hot)?;
    finish_bad(ctx, label, "draw 2x cap", tx, ready.entries, 0)
}

fn bad_signer(ctx: &Ctx, builder: &TxBuilder<'_>, label: &str) -> R<()> {
    let (_, p) = tank_coin(ctx)?;
    // Build a valid draw with the current hot key, then sign it with another key
    // (default: the cold key; FT_BAD_SIGNER=hot after a rekey tests the retired key).
    let good = std::env::var("FT_GOOD_SIGNER").unwrap_or_else(|_| "hot".into());
    let bad = std::env::var("FT_BAD_SIGNER").unwrap_or_else(|_| "cold".into());
    let (ready, _) = draw(ctx, builder, p.cap as u64 / 2, &good, None)?;
    let mut tx = ready.tx.clone();
    resign_actor(&mut tx, &ready.entries, 0, &signer_key(ctx, &bad)?)?;
    finish_bad(ctx, label, "draw signed by non-hot key", tx, ready.entries, 0)
}

fn bad_pocket(ctx: &Ctx, builder: &TxBuilder<'_>, label: &str) -> R<()> {
    let (ready, s_amt) = sponsor(ctx, builder)?;
    let mut tx = ready.tx.clone();
    // The user keeps the sponsored sompi as change instead of paying it as fee.
    tx.outputs[3].value += s_amt;
    resign_p2pk(&mut tx, &ready.entries, 2, &ctx.payer)?;
    finish_bad(ctx, label, "sponsor pocketed as change", tx, ready.entries, 1)
}

fn bad_nocov(ctx: &Ctx, builder: &TxBuilder<'_>, label: &str) -> R<()> {
    let (ready, _) = sponsor(ctx, builder)?;
    let mut tx = ready.tx.clone();
    // Drop the hotcell minter input and its two outputs: no target covenant is spent.
    tx.inputs.remove(0);
    tx.outputs.remove(0);
    tx.outputs.remove(0);
    if let Some(b) = tx.outputs[0].covenant.as_mut() {
        b.authorizing_input = 0;
    }
    let entries = vec![ready.entries[1].clone(), ready.entries[2].clone()];
    resign_p2pk(&mut tx, &entries, 1, &ctx.payer)?;
    finish_bad(ctx, label, "sponsor without a hotcell spend", tx, entries, 0)
}

fn bad_topup(ctx: &Ctx, builder: &TxBuilder<'_>, label: &str) -> R<()> {
    let (_, p) = tank_coin(ctx)?;
    // Build a valid minimum top-up, then move 1 sompi from the tank back to change.
    let ready = topup(ctx, builder, p.min_topup as u64, 0)?;
    let mut tx = ready.tx.clone();
    tx.outputs[0].value -= 1;
    tx.outputs[1].value += 1;
    resign_p2pk(&mut tx, &ready.entries, 1, &ctx.payer)?;
    finish_bad(ctx, label, "top-up 1 sompi below minimum", tx, ready.entries, 0)
}

fn bad_close(ctx: &Ctx, builder: &TxBuilder<'_>, label: &str) -> R<()> {
    let (ready, _) = close(ctx, builder)?;
    let mut tx = ready.tx.clone();
    let hot = signer_key(ctx, "hot")?;
    resign_actor(&mut tx, &ready.entries, 0, &hot)?;
    finish_bad(ctx, label, "close signed by hot key", tx, ready.entries, 0)
}

fn finish_bad(ctx: &Ctx, label: &str, what: &str, tx: Transaction, entries: Vec<UtxoEntry>, check_input: usize) -> R<()> {
    let ready = commit(tx, entries.clone())?;
    let local = match execute_input_with_covenants(&ready.tx, entries, check_input) {
        Ok(()) => "UNEXPECTED-ACCEPT".to_string(),
        Err(e) => format!("reject: {e}"),
    };
    emit(ctx, label, what, "reject", &ready, &local, ctx.state.clone())
}

/// Replace the 64-byte Schnorr signature inside a covenant input's signature script.
fn resign_actor(tx: &mut Transaction, entries: &[UtxoEntry], index: usize, key: &Keypair) -> R<()> {
    let script = tx.inputs[index].signature_script.clone();
    // Locate the signature push: OP_DATA_65 followed by 64 bytes and the SIGHASH_ALL byte.
    let mut at = None;
    for k in 0..script.len().saturating_sub(66) {
        if script[k] == 65 && script[k + 65] == SIG_HASH_ALL.to_u8() {
            if at.is_some() {
                return Err("ambiguous signature push".into());
            }
            at = Some(k + 1);
        }
    }
    let at = at.ok_or("signature push not found")?;
    let mtx = MutableTransaction::with_entries(tx.clone(), entries.to_vec());
    let sig = sign(&mtx, index, key);
    tx.inputs[index].signature_script[at..at + 65].copy_from_slice(&sig);
    Ok(())
}

fn resign_p2pk(tx: &mut Transaction, entries: &[UtxoEntry], index: usize, key: &Keypair) -> R<()> {
    let mtx = MutableTransaction::with_entries(tx.clone(), entries.to_vec());
    tx.inputs[index].signature_script = p2pk_signature(&sign(&mtx, index, key));
    Ok(())
}

fn num_push(v: i64) -> Vec<u8> {
    let mut b = kaspa_txscript_num(v);
    let mut out = vec![b.len() as u8];
    out.append(&mut b);
    out
}

fn kaspa_txscript_num(v: i64) -> Vec<u8> {
    // Minimal little-endian script number (positive values only here).
    let mut n = v as u64;
    let mut out = Vec::new();
    while n > 0 {
        out.push((n & 0xff) as u8);
        n >>= 8;
    }
    if out.last().is_some_and(|b| b & 0x80 != 0) {
        out.push(0);
    }
    out
}

fn replace_once(hay: &mut [u8], from: &[u8], to: &[u8]) -> R<()> {
    if from.len() != to.len() {
        return Err("encoded widths differ".into());
    }
    let hits: Vec<usize> = (0..=hay.len() - from.len()).filter(|&k| &hay[k..k + from.len()] == from).collect();
    if hits.len() != 1 {
        return Err(format!("amount push found {} times", hits.len()).into());
    }
    hay[hits[0]..hits[0] + to.len()].copy_from_slice(to);
    Ok(())
}

// ---------- output ----------

fn after_tank(ctx: &Ctx, ready: &Ready, tank_index: u32, payer_index: Option<u32>) -> R<Value> {
    let mut next = ctx.state.clone();
    next["tank"] = tank_json(&ready.tx, tank_index);
    if let Some(pi) = payer_index {
        next["payer"] = coin_json(&ready.tx, pi);
    }
    Ok(next)
}

fn tank_json(tx: &Transaction, index: u32) -> Value {
    let o = &tx.outputs[index as usize];
    json!({"txid": tx.id().to_string(), "index": index, "value": o.value, "script": hex(o.script_public_key.script())})
}

fn coin_json(tx: &Transaction, index: u32) -> Value {
    json!({"txid": tx.id().to_string(), "index": index, "value": tx.outputs[index as usize].value})
}

fn emit(ctx: &Ctx, label: &str, what: &str, expect: &str, r: &Ready, local: &str, next: Value) -> R<()> {
    let row = json!({"label": label, "what": what, "expect": expect, "local": local, "fee": r.fee.to_string(),
        "storage": r.storage, "compute": r.compute, "transient": r.transient, "feeRate": ctx.rate,
        "tx": serde_json::from_str::<Value>(&tx_json(&r.tx))?, "next": next});
    fs::write(format!("{}/{label}.json", ctx.out), serde_json::to_string(&row)?)?;
    println!("{label}: {what} expect={expect} local={} fee={} storage={} compute={}",
        if local.len() > 160 { &local[..160] } else { local }, r.fee, r.storage, r.compute);
    Ok(())
}

// ---------- helpers (shared with hotcell's tool) ----------

fn sign(tx: &MutableTransaction<Transaction>, index: usize, key: &Keypair) -> Vec<u8> {
    let digest = calc_schnorr_signature_hash(&tx.as_verifiable(), index, SIG_HASH_ALL, &SigHashReusedValuesUnsync::new());
    let mut w = key.sign_schnorr(Message::from_digest(digest.as_bytes())).as_ref().to_vec();
    w.push(SIG_HASH_ALL.to_u8());
    w
}

fn load_key(var: &str, address_var: Option<&str>) -> R<(Keypair, [u8; 32])> {
    let path = std::env::var(var).map_err(|_| var.to_string())?;
    let secret = hex_decode(fs::read_to_string(&path)?.trim())?;
    let key = Keypair::from_secret_key(&Secp256k1::new(), &SecretKey::from_slice(&secret)?);
    let public = key.x_only_public_key().0.serialize();
    if let Some(av) = address_var {
        let expect = std::env::var(av).map_err(|_| av.to_string())?;
        let address = Address::try_from(expect.trim())?;
        if address.prefix != Prefix::Testnet || address.version != Version::PubKey || address.payload.as_slice() != public {
            return Err("payer key does not match its testnet address".into());
        }
    }
    Ok((key, public))
}

fn load_funding(path: &str, payer_public: &[u8; 32]) -> R<Coin> {
    let text = fs::read_to_string(path)?;
    let get = |k: &str| -> R<String> {
        text.lines().find_map(|l| l.strip_prefix(&format!("{k}=")).map(|v| v.trim().to_string())).ok_or_else(|| format!("funding {k}").into())
    };
    let script = hex_decode(&get("script")?)?;
    if script.as_slice() != p2pk(payer_public).script() {
        return Err("funding script".into());
    }
    Ok(Coin {
        outpoint: TransactionOutpoint::new(TransactionId::from_str(&get("txid")?)?, get("index")?.parse()?),
        entry: UtxoEntry::new(get("amount")?.parse()?, ScriptPublicKey::from_vec(0, script), get("blockDaa")?.parse()?, get("coinbase")? == "1", None),
    })
}

fn env_i(k: &str, d: i64) -> R<i64> {
    Ok(std::env::var(k).ok().map(|v| v.parse()).transpose()?.unwrap_or(d))
}
fn s<'a>(v: &'a Value, k: &str) -> R<&'a str> {
    v.get(k).and_then(|x| x.as_str()).ok_or_else(|| format!("missing {k}").into())
}
fn u(v: &Value, k: &str) -> R<u64> {
    v.get(k).and_then(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.parse().ok()))).ok_or_else(|| format!("missing {k}").into())
}
fn i(v: &Value, k: &str) -> R<i64> {
    v.get(k).and_then(|x| x.as_i64().or_else(|| x.as_str().and_then(|s| s.parse().ok()))).ok_or_else(|| format!("missing {k}").into())
}
fn arr32(h: &str) -> R<[u8; 32]> {
    let v = hex_decode(h)?;
    v.as_slice().try_into().map_err(|_| "need 32 bytes".into())
}

fn p2pk(public_key: &[u8; 32]) -> ScriptPublicKey {
    let mut script = Vec::with_capacity(34);
    script.push(32);
    script.extend_from_slice(public_key);
    script.push(0xac);
    ScriptPublicKey::from_vec(0, script)
}

fn p2pk_signature(raw: &[u8]) -> Vec<u8> {
    let mut script = vec![raw.len() as u8];
    script.extend_from_slice(raw);
    script
}

fn commit(mut tx: Transaction, entries: Vec<UtxoEntry>) -> R<Ready> {
    let calculator = MassCalculator::new(1, 10, 1_000_000_000_000);
    let populated = MutableTransaction::with_entries(tx.clone(), entries.clone());
    let storage = calculator.calc_contextual_masses(&populated.as_verifiable()).ok_or("storage mass")?.storage_mass;
    if storage > STORAGE_LIMIT {
        return Err(format!("storage {storage}").into());
    }
    tx.set_storage_mass(storage);
    tx.finalize();
    let masses = calculator.calc_non_contextual_masses(&tx);
    let input_value: u64 = entries.iter().map(|e| e.amount).sum();
    let output_value: u64 = tx.outputs.iter().map(|o| o.value).sum();
    if input_value < output_value {
        return Err("values".into());
    }
    Ok(Ready { tx, entries, storage, compute: masses.compute_mass, transient: masses.transient_mass, fee: input_value - output_value })
}

fn required_fee(item: &Ready, rate: u64) -> u64 {
    let relay = item.compute.max(item.transient.div_ceil(2));
    item.storage.max(relay).saturating_mul(rate).max(1)
}

fn fit_fee(rate: u64, build: impl Fn(u64) -> R<Ready>) -> R<Ready> {
    let mut fee = rate.saturating_mul(2_000).max(1);
    let mut last = String::from("no fee");
    for _ in 0..10 {
        match build(fee) {
            Ok(ready) => {
                let need = required_fee(&ready, rate);
                if ready.fee >= need {
                    return Ok(ready);
                }
                last = format!("need {need} had {}", ready.fee);
                fee = need;
            }
            Err(error) => {
                last = error.to_string();
                return Err(last.into());
            }
        }
    }
    Err(last.into())
}

fn tx_json(tx: &Transaction) -> String {
    let raw = borsh::to_vec(tx).expect("borsh");
    format!("{{\"id\":\"{}\",\"borsh\":\"{}\"}}", tx.id(), hex(&raw))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(text: &str) -> R<Vec<u8>> {
    if text.len() % 2 != 0 {
        return Err("hex".into());
    }
    (0..text.len()).step_by(2).map(|k| u8::from_str_radix(&text[k..k + 2], 16).map_err(|e| e.into())).collect()
}
