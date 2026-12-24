# Ombre Exchange

Ombre Exchange lets two people swap **Ombre (OMB)** directly for **ETH, USDC, USDT, DAI or USDS**. It is a program
that runs on your own computer, not a trading website.

- **No accounts and no sign-up.** You do not register anywhere.
- **No middleman.** Nobody else holds your coins at any time, and the project cannot stop or reverse a swap.

> **Before you start.** Either both coins change hands, or each side can take its own back. Your computer does this,
> so it must be running before the deadline shown. If you pay with ETH or a stablecoin and stay offline past that
> deadline, you can lose the payment.

> **Unaudited.** Nobody outside the project has reviewed this software yet.

## Status

In development. **It cannot swap anything yet.** This version contains the protocol and the library that makes and
checks the keys. The contract, the swap program and the command line follow. Swaps on Ombre's mainnet stay switched
off until that network has launched.

## How a swap works

1. Two people agree on the amounts.
2. The one who pays with ETH or a stablecoin locks the payment in a contract made for this swap, on Arbitrum One.
   Nobody controls that contract, and it can only pay one of the two.
3. The other one sends the OMB to a new Ombre address. Each side has half of its key, so neither can spend from it
   alone.
4. After 20 Ombre blocks, about 20 minutes, the locked payment is released to the one who sent the OMB. Taking it
   publishes the missing half of the key, and the OMB can be collected.
5. If the OMB does not arrive, the one who locked the payment takes it back. Taking it back publishes the other half of
   the key, so any OMB that did arrive can be taken back too.

A swap takes about 40 minutes when both sides are online. [docs/protocol.md](docs/protocol.md) has the details.

## What it cannot protect you from

- **Being offline.** See the warning at the top. The deadline for the one who pays with ETH or a stablecoin is 30
  hours after the payment was locked. The one who pays with OMB has 56 hours. After that, the OMB comes back only
  when the other one has taken the payment back.
- **A freeze by the issuer.** The companies behind USDC and USDT can freeze any address, including the contract of
  your swap or your own. The issuer of USDS cannot do that today, but it can change the token's contract.
- **Arbitrum One itself.** Its Security Council can change that network at any time. In April 2026 it used this power
  to [freeze 30,766 stolen ETH](https://forum.arbitrum.foundation/t/security-council-emergency-action-21-04-2026/30803).
- **A rewritten Ombre chain.** Waiting for 20 blocks makes it harder to undo an OMB payment. It does not make it
  impossible.
- **Public data on Arbitrum One.** Everybody can see the amounts, addresses and times there.
- **Price changes.** The one who pays with ETH or a stablecoin can still back out for up to 30 hours.

## Build and test

You need [Rust](https://rustup.rs) and a C compiler as the linker. `rust-toolchain.toml` picks the Rust version.

```sh
git clone https://git.code.sf.net/p/ombre/exchange ombre-exchange
cd ombre-exchange
cargo fetch --locked
cargo test --locked --offline
```

`tests/run-tests.py` runs these tests and two more: a second implementation in Python that checks the same vectors,
and a check of the addresses with Ombre's own wallet. It needs Python 3.15 and `ombre-wallet-rpc`:

```sh
python3.15 tests/run-tests.py --ombre-bin ~/ombre/build/release/bin
```

## Files

| Path | Content |
| :--- | :--- |
| `docs/protocol.md` | The protocol: deal, keys, contract, time limits, failures |
| `crates/swap-keys` | The library for keys, proofs and Ombre addresses |
| `tests/vectors.txt` | Test vectors that both implementations check |
| `tests/reference.py` | The second implementation, in plain Python |
| `tests/wallet_check.py` | The check with Ombre's own wallet |
| `tests/run-tests.py` | Runs everything |

## License

[3-Clause BSD](LICENSE), like Ombre. The idea comes from the ETH-XMR swap of
[Elizabeth Binks and others](https://github.com/AthanorLabs/atomic-swap). This is a new implementation that contains
none of its code.
