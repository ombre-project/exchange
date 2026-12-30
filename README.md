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

In development. **You cannot use it yet.** This version contains the protocol, the library that makes and checks the
keys, the contract that holds the payment, the engine that decides every step of a swap, and the connection to the nodes
of both networks. Its tests run whole swaps with real nodes, all on one computer: Ombre's own node and wallet, and
Foundry's Anvil in place of Arbitrum One and Ethereum. The contract is not on any public network yet. The command line
follows. Swaps on Ombre's mainnet stay switched off until that network has launched.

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

A swap takes about an hour when both sides are online. [docs/protocol.md](docs/protocol.md) has the details.

## What it cannot protect you from

- **Being offline.** See the warning at the top. The one who pays with ETH or a stablecoin must be back within 30 hours
  after the payment was locked, and the one who pays with OMB within 48. After that, the OMB comes back only when the
  other one has taken the payment back. Do not count on these hours: if Arbitrum One stops working in the meantime,
  there is [much less time](docs/protocol.md#6-time-limits-on-arbitrum-one).
- **A freeze by the issuer.** The companies behind USDC and USDT can freeze any address, including the contract of
  your swap or your own. The issuer of USDS cannot do that today, but it can change the token's contract.
- **Arbitrum One itself.** Its Security Council can change that network at any time. In 2026 it used this power twice to
  freeze stolen coins, in
  [April](https://forum.arbitrum.foundation/t/security-council-emergency-action-21-04-2026/30803) and
  [October](https://forum.arbitrum.foundation/t/security-council-emergency-action-30-10-2026/31625).
- **A rewritten Ombre chain.** Waiting for 20 blocks makes it harder to undo an OMB payment. It does not make it
  impossible. **While few people mine Ombre, somebody with rented computers can undo even more blocks.** Keep swaps
  small until the network has grown.
- **Curious eyes.** Everybody can see the amounts, addresses and times on Arbitrum One. Whoever pays with OMB also shows
  the other one the main address of the wallet and some of the coins in it. Use a separate wallet for swaps.
- **Price changes.** The one who pays with ETH or a stablecoin can still back out for up to 30 hours. If you offer OMB
  for sale, everybody who accepts gets this choice for nothing.

## Build and test

You need [Rust](https://rustup.rs), a C compiler such as GCC or Clang, and [Foundry](https://getfoundry.sh) 1.11.0 for
the contracts. `rust-toolchain.toml` picks the Rust version and `contracts/foundry.toml` the Solidity compiler. The C
compiler builds SQLite, which keeps the journal of the swaps, and libsecp256k1, which signs Ethereum transactions.

```sh
git clone https://git.code.sf.net/p/ombre/exchange ombre-exchange
cd ombre-exchange
cargo fetch --locked
cargo test --locked --offline
cd contracts
forge test
```

`forge test` checks the contract with one million secrets, which takes some minutes on a small computer.

`tests/run-tests.py` runs all of this and repeats the contract tests with the rules of Ethereum's next upgrade. It adds
the tests with real nodes, a second implementation in Python that checks the same vectors, and a check of the addresses
with Ombre's own wallet. It needs Python 3.15, and `ombred` and `ombre-wallet-rpc` from Ombre's commit 3.18
(`9ce153fe7`) or later:

```sh
python3.15 tests/run-tests.py --ombre-bin ~/ombre/build/release/bin
```

## Files

| Path | Content |
| :--- | :--- |
| `docs/protocol.md` | The protocol: deal, keys, contract, time limits, failures |
| `crates/swap-keys` | The library for keys, proofs and addresses |
| `crates/swap-engine` | The engine: decides every step of a swap and writes the journal |
| `crates/swap-engine/tests` | Its tests with simulated networks: outages, cheaters, and a kill at every moment |
| `crates/swap-nodes` | The connection to Arbitrum One, Ethereum, and the user's own Ombre node and wallet |
| `crates/swap-nodes/tests` | Its tests with real nodes: whole swaps, sources that lie, and a kill at every transaction |
| `contracts/src` | The escrow, its factory and the key check on Ombre's curve, in Solidity |
| `contracts/test` | Their tests |
| `tests/vectors.txt` | Test vectors that Rust, Solidity and Python check |
| `tests/reference.py` | The second implementation, in plain Python |
| `tests/wallet_check.py` | The check with Ombre's own wallet |
| `tests/run-tests.py` | Runs everything |

## License

[3-Clause BSD](LICENSE), like Ombre. The idea comes from the ETH-XMR swap of
[Elizabeth Binks and others](https://github.com/AthanorLabs/atomic-swap). This is a new implementation that contains
none of its code.
