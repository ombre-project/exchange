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

In development. The program is for **test networks only**: Arbitrum Sepolia and Ombre's testnet, where nothing is worth
anything. So far, all its tests have used private chains on one computer. It cannot swap real money yet. The contract
that holds the payments is not on Arbitrum One, and swaps on Ombre's mainnet stay switched off until that network has
launched and somebody signs its checkpoints.

## How a swap works

1. Two people agree on the amounts.
2. The one who pays with ETH or a stablecoin locks the payment in a contract made for this swap, on Arbitrum One.
   Nobody controls that contract, and it can only pay one of the two.
3. The other one sends the OMB to a new Ombre address. Each side has half of its key, so neither can spend from it
   alone.
4. After 20 Ombre blocks, about 20 minutes, and once Ombre's signers have made the OMB payment final, the locked payment
   is released to the one who sent the OMB. Taking it publishes the missing half of the key, and the OMB can be
   collected.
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
- **Ombre's signers.** While few people mine Ombre, somebody with rented computers can rewrite many of its blocks. So an
  OMB payment counts only when Ombre's signers have signed [a checkpoint](docs/protocol.md#9-rules-for-the-program) that
  covers it. After that, no Ombre node undoes it. But whoever has the keys of three signers can still cheat, and on the
  testnet, one person runs all five today. If the signers stop working, no swap begins, and what is already paid goes
  back to both sides.
- **Curious eyes.** Everybody can see the amounts, addresses and times on Arbitrum One. The servers that you ask about
  them also see where you are, unless you ask them through Tor (`proxy` in the settings). Whoever pays with OMB shows
  the other one the main address of the wallet and some of the coins in it. Use a separate wallet for swaps.
- **Price changes.** The one who pays with ETH or a stablecoin can still back out for up to 30 hours. If you offer OMB
  for sale, everybody who accepts gets this choice for nothing.

## Try it on the test networks

You need a computer with Linux that can stay on for some hours, and an Ombre node on it: `ombred --testnet` from Ombre's
commit 3.27 (`a52a68cac`) or later, with all blocks, and without the option `--no-notary`. The next section says what
else you need to build the program.

1. Build it:

   ```sh
   cargo build --locked --release -p ombre-exchange
   ```

2. Start it. The first time, it only writes its settings:

   ```sh
   target/release/ombre-exchange --testnet
   ```

   Read `~/.ombre-exchange/testnet/settings.txt`, and name the place of Ombre's `ombre-wallet-rpc` as `wallet-program`.
3. Start it again. Choose a password, and write down the 25 words that it shows. They are the key to everything that the
   program holds.
4. Now it shows an Ombre address and an account that begins with `0x`. Put there what you want to swap. For the fees,
   the account needs some ETH on Arbitrum Sepolia, and some on Ethereum's test network Sepolia. Both are free on
   [many websites](https://docs.arbitrum.io/for-devs/dev-tools-and-resources/chain-info), and so is
   [Circle's test USDC](https://faucet.circle.com). Or type `mint 100 for 1`, and you have 100 tUSDT.
5. `status` shows what has arrived, and what is missing. `help` shows all commands.

One of the two people makes offers in `settings.txt`. The other one types `offers` with the address of the first one,
and takes one of them with `take`. Between two computers, the programs find each other through
[Tor](https://www.torproject.org), and `settings.txt` says how. For a first try, both can run on one computer, each in a
folder of its own (`--folder`). The address of the offers is `127.0.0.1` then.

**Keep the program running until the swap is over.** It says until when it must run again if it stops.

**Make a backup.** The keys of a swap are only on your computer, and the 25 words do not bring them back. So name a
folder on another disk as `backup` in the settings. If your computer breaks during a swap, another one can go on with
it: `ombre-exchange --testnet restore BACKUP` needs this backup and your words. Never start the old program again after
that.

## Build and test

You need [Rust](https://rustup.rs), a C compiler such as GCC or Clang, and [Foundry](https://getfoundry.sh) 1.11.0 for
the contracts. `rust-toolchain.toml` picks the Rust version and `contracts/foundry.toml` the Solidity compiler. The C
compiler builds SQLite, which keeps the journal of the swaps, libsecp256k1, which signs Ethereum transactions, and
AWS-LC, which encrypts connections to other computers and the backup.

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
with Ombre's own wallet. It needs Python 3.15, and `ombred` and `ombre-wallet-rpc` from Ombre's commit 3.27
(`a52a68cac`) or later:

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
| `crates/swap-nodes` | The connection to Arbitrum One, Ethereum, Algorand, and the user's own Ombre node and wallet |
| `crates/swap-nodes/tests` | Its tests with real nodes: whole swaps, sources that lie, and a kill at every transaction |
| `crates/ombre-exchange` | The program: settings, commands, offers, the connection to other people, and the backup |
| `crates/ombre-exchange/tests` | Its tests with whole programs that swap with each other |
| `contracts/src` | The escrow, its factory and the key check on Ombre's curve, in Solidity |
| `contracts/test` | Their tests, and the token tUSDT for the test networks |
| `contracts/deploy` | The compiled code that everybody can put on a chain |
| `tests/vectors.txt` | Test vectors that Rust, Solidity and Python check |
| `tests/reference.py` | The second implementation, in plain Python |
| `tests/wallet_check.py` | The check with Ombre's own wallet |
| `tests/run-tests.py` | Runs everything |

## License

[3-Clause BSD](LICENSE), like Ombre. The idea comes from the ETH-XMR swap of
[Elizabeth Binks and others](https://github.com/AthanorLabs/atomic-swap). This is a new implementation that contains
none of its code.
