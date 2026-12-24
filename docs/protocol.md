# The Ombre Exchange protocol, version 1

This is a draft, and nobody outside the project has reviewed it. `crates/swap-keys` implements sections 2 to 4, and
`contracts` implements section 5. The program that follows sections 6 to 9 is the next step.

## 1. The idea

Two people swap OMB for ETH or a stablecoin:

- the **buyer** pays ETH or a stablecoin on Arbitrum One and gets OMB;
- the **seller** pays OMB and gets ETH or a stablecoin.

Either one can publish the offer (the maker) or accept it (the taker). The protocol does not depend on that.

Ombre has no contracts and no payments that return by themselves. So the buyer always pays first, into an escrow
contract. The seller then sends the OMB to an Ombre address whose spend key is the sum of two halves, one from each
side. Taking money out of the escrow publishes the half of whoever takes it:

- the seller's **claim** publishes the seller's half, so the buyer can collect the OMB;
- the buyer's **refund** publishes the buyer's half, so the seller can take the OMB back.

At any moment only one of the two can act. That is what keeps one side from getting both payments.

## 2. The deal

Both sides first agree on a deal. All amounts are whole numbers of the smallest unit. A deal has an identifier, the
Keccak-256 hash of these 15 words of 32 bytes. Numbers are big-endian and addresses are padded on the left with zeros,
as in Solidity's `abi.encode`.

| Word | Content |
| ---: | :--- |
| 1 | The ASCII text `Ombre Exchange v1 deal`, filled up with zero bytes |
| 2 | Ombre network: 1 mainnet, 2 testnet, 3 stagenet, 4 regtest |
| 3 | Hash of that network's block 0 |
| 4 | OMB amount, in units of 0.000000001 OMB |
| 5 | Confirmations: how many blocks must follow the one with the OMB payment |
| 6 | Chain ID of the EVM chain |
| 7 | Address of the contract that opens the escrow (the factory) |
| 8 | Token address, or 0 for ETH |
| 9 | Token amount |
| 10 | Buyer's address: pays into the escrow and gets any refund |
| 11 | Seller's address: gets the payment |
| 12 | T1, in seconds after the escrow opens |
| 13 | T2, in seconds after the escrow opens |
| 14 | 32 random bytes from the buyer |
| 15 | 32 random bytes from the seller |

A deal is refused if an amount is 0, if it asks for fewer than 10 confirmations (Ombre lets nobody spend younger
coins), if T1 is 0 or T2 is not after T1, if the chain ID, the factory, the buyer or the seller is 0, or if both random
values are the same.

## 3. Keys

`G` is the base point of Ed25519 and `L` its order, 2^252 + 27742317777372353535851937790883648493.

`H(...)` is the Keccak-256 hash of the given words, read as a little-endian number modulo L. Texts and numbers become
words as in section 2, and a point is its 32-byte encoding.

Every swap uses new secrets. Before a side sends anything about them, it saves them to disk.

| | Buyer | Seller |
| :--- | :--- | :--- |
| Spend share, a random number from 1 to L - 1 | `a` | `b` |
| View share, a random number from 1 to L - 1 | `v` | `w` |
| Public share | `A = a*G` | `B = b*G` |

Each side sends its public share, a proof that it knows the secret of it, and its view share.

**Checking a public share.** The 32 bytes must be the one correct encoding of a curve point. The point must not be the
identity, and it must have no small-order part (`L` times the point is the identity).

**The proof.** Without it, a buyer could send a public share that cancels out the seller's, and spend the OMB alone.
For the public share `S = s*G`, with the role as the number 1 (buyer) or 2 (seller):

1. pick a new secret number `k` from 1 to L - 1 and compute `R = k*G`;
2. compute `c = H("Ombre Exchange v1 proof", role, deal ID, S, R)`;
3. send `R` and `z = k + c*s mod L`: 32 bytes each, `z` in little-endian.

The receiver refuses `z` if it is L or more, computes `z*G - c*S`, and compares its encoding with the 32 bytes of `R`.
The identity is refused. The proof fits one key, one role and one deal.

`k` is `H("Ombre Exchange v1 proof nonce", s, 32 random bytes, role, deal ID)`, so a bad random number generator alone
does not give the secret away.

**The joint address.** Its spend key is `A + B`, and its secret view key is `v + w mod L`. It is a standard Ombre
address. Both sides compute it, and both can watch it. The pair is refused if the spend key is the identity, if the
view key is 0, or if both public keys are equal, as in the addresses of legacy Ombre wallets.

**The commitment** to a public share is the Keccak-256 hash of its 32-byte Ombre encoding. The escrow is bound to both
commitments.

## 4. Revealed secrets

A claim or refund carries the spend share as a `uint256`. That is big-endian, while Ombre writes the same number in
little-endian bytes. Whoever reads a published share checks that the two shares together give the spend key of the
joint address, and only then uses them.

**Ombre's wallet does not do this check.** `generate_from_keys` of `ombre-wallet-rpc` accepts any address together with
any keys, and answers with the address that it was given.

## 5. The escrow contract

Every swap has its own `Escrow`, at its own address. If an issuer freezes one escrow, the other swaps go on. The
`EscrowFactory` opens the escrow, takes the payment into it, and checks that the balance grew by exactly the agreed
amount. The factory has no owner, no settings and no way to change or empty an escrow.

**The terms.** An escrow is bound to these nine words, encoded like a deal:

| Word | Name | Content |
| ---: | :--- | :--- |
| 1 | `buyer` | Buyer's address: pays into the escrow and gets any refund |
| 2 | `seller` | Seller's address: gets the payment |
| 3 | `asset` | Token address, or 0 for ETH |
| 4 | `amount` | Payment, in the smallest unit of the asset |
| 5 | `buyerKey` | Commitment to the buyer's public share `A` |
| 6 | `sellerKey` | Commitment to the seller's public share `B` |
| 7 | `t1` | T1, in seconds after the escrow opens |
| 8 | `t2` | T2, in seconds after the escrow opens |
| 9 | `dealId` | The deal ID |

**The address** follows from the terms, so both sides know it before anything is paid. It is the CREATE2 address
(EIP-1014) for the factory, the Keccak-256 hash of the nine words, and the code of a minimal proxy (EIP-1167) for
`IMPLEMENTATION()` of the factory. `escrowOf(terms)` computes it, too. Every other call takes the terms as well, and
the escrow refuses terms that do not give its own address.

**The calls.** T1 and T2 count from the block that opens the escrow.

| Call | Who can send it | When it works |
| :--- | :--- | :--- |
| `open(terms, minOpenTime, maxOpenTime)`, to the factory | the buyer | once, from the first to the second time |
| `ready(terms)` | the buyer | once, before T1 |
| `claim(terms, b)` pays the seller | anybody who knows `b` | when it is the seller's turn |
| `refund(terms, a)` pays the buyer | anybody who knows `a` | when it is the buyer's turn |
| `payout(terms)` repeats a payment that failed | anybody | after a claim or refund |

| Whose turn it is | Before `ready` | After `ready` |
| :--- | :--- | :--- |
| Before T1 | the buyer can refund | the seller can claim |
| From T1, before T2 | the seller can claim | the seller can claim |
| From T2 | the buyer can refund | the buyer can refund |

- **Opening.** Only the buyer can open the escrow, because the payment is taken from the account that calls the
  factory. The call names the earliest and the latest time at which it may run. Arbitrum's blocks may be dated up to
  24 hours behind the real time, and without this limit an escrow could open with most of T1 already gone.
- **Ready.** `ready` tells the seller that the OMB has arrived.
- **Secrets.** The contract accepts a secret `s` only if `0 < s < L` and the hash of the encoded point `s*G` equals the
  commitment. It computes the point itself, on Ombre's own curve. The known ETH-XMR swaps need a proof across two
  curves instead; this one does not. The events `Claimed(b)` and `Refunded(a)` publish the secret for the other side.
- **Final.** A claim or refund is final, even if the payment fails, for example because the token is paused. `payout`
  repeats it later, to the same address. Without this rule, a failed claim would publish the seller's secret and
  still leave the payment to the buyer. Only the event `PaidOut` shows that the payment has left the escrow.
- **ETH** is sent with all the gas that is left, because accounts may contain code (EIP-7702). The answer of such an
  account is not read, so it cannot stop a claim.
- **Everything goes to one side.** A payment is all that the escrow holds. So a token whose balances change later
  cannot leave a rest behind.
- **Frozen factory.** If an issuer freezes the factory, no new swap can open with that token. Open escrows do not need
  the factory.

The contracts are the same on every EVM chain with the Cancun upgrade: assets, amounts and time limits come with the
terms. The factory needs the precompiled contract for modular exponentiation (EIP-198) and cannot be created on a chain
where the key check does not work.

With simple test tokens, opening costs 117,000 to 162,000 gas, `ready` 37,000, and a claim or refund 174,000 to 248,000.
The last figure depends on the secret: each 1 in its binary form adds a step. Amsterdam, the upgrade that Ethereum plans
for 26 January 2027, makes new storage and new accounts more expensive. After it, opening costs 431,000 to 571,000, and
a claim or refund up to 406,000. The contracts contain no fixed amount of gas, so new prices do not break them.

## 6. Time limits on Arbitrum One

These limits belong to the chain and not to the contract. Another chain needs its own, and its own rule for when a
payment there is final.

| | Value | Reason |
| :--- | :--- | :--- |
| Confirmations | 20 | Monero had to undo 18 blocks in September 2025. Ten would not have been enough. |
| Wait for 1 + 20 blocks | 21 minutes on average | 99.9% are done after 38 minutes, or 2.5 hours if the hash rate drops to a quarter |
| Buyer decides | within 5 hours | 30 minutes until Ethereum has finalized the escrow, 2.5 hours for the blocks, 30 minutes to act, and a reserve |
| T1 | 30 hours | 5 hours, plus 24 hours until a transaction can be forced in through Ethereum, plus 1 hour that Arbitrum's clock may run ahead |
| T2 | 56 hours | T1, the same 25 hours, and 1 hour to act |

## 7. The steps

1. Both sides exchange their addresses and random values, and compute the deal ID.
2. Both create their shares, save them, exchange public shares, proofs and view shares, and check them. The seller
   also proves to have the OMB (`get_reserve_proof`).
3. The buyer opens the escrow and pays into it.
4. The seller waits until Ethereum has finalized the block that opened the escrow, checks the escrow's terms, balance
   and opening time, and sends the OMB to the joint address in one payment.
5. The buyer waits for the confirmations, checks the payment (section 9) and calls `ready`.
6. The seller claims with `b`.
7. The buyer computes the spend key `a + b mod L` and sends the OMB on to the buyer's own wallet.

## 8. When something goes wrong

| What happens | Who acts | Result |
| :--- | :--- | :--- |
| No OMB arrives, or the wrong amount | The buyer refunds before T1 | Each side has its own coins |
| The buyer refunds after the OMB arrived | The seller uses `a` to take the OMB back | Each side has its own coins |
| The buyer disappears after the OMB arrived | The seller claims from T1 | The swap is complete. The buyer can collect the OMB at any later time |
| The seller does not claim before T2 | The buyer refunds from T2 | Each side can take its own coins back. The OMB stays locked until the buyer acts |
| **The buyer is offline from the payment until T1** | A dishonest seller claims at T1, without having paid | **The buyer loses the payment** |

The protocol relies on both chains:

- **Ombre:** nobody rewrites more than 20 blocks. Otherwise the buyer can lose the OMB after the seller's claim.
- **Arbitrum One:** every transaction gets in within 24 hours, if necessary through Ethereum, and contracts do what
  their code says. Arbitrum's Security Council can change both at once. In April 2026 it used that power to
  [freeze 30,766 stolen ETH](https://forum.arbitrum.foundation/t/security-council-emergency-action-21-04-2026/30803).

## 9. Rules for the program

1. **Save first.** Secrets, the deal, the other side's shares, every signed transaction and every deadline are on disk
   before the message or transaction that depends on them is sent. The database uses `synchronous=FULL`, because the
   usual setting can lose the last entry in a power cut.
2. **One share, one deal.** A spend share is never used twice.
3. **Wait until it is final.** The seller sends OMB only when two independent sources say that Ethereum has finalized
   the escrow's opening. A claim or refund is finished only when it is final too. Until then the program watches it,
   and sends it again if it disappears.
4. **Check the OMB payment.** The joint address must hold one output of exactly the agreed amount, with `unlock_time` 0
   and the agreed confirmations. Ombre's nodes do not relay a payment with another `unlock_time`, but a miner can still
   put one into a block, and the buyer could then not spend it for years.
5. **A failed transaction publishes its secret too.** The seller never sends a claim in the last 2 hours before T2, or
   while Arbitrum One makes no blocks. Close to T1, with the OMB already there, the buyer calls `ready()` and does not
   refund.
6. **Keep ETH for the fees.** Before a swap starts, each side's account must hold enough ETH for every transaction that
   side may need, on top of the payment. That means their full gas limits at five times the current price or more,
   because fees can jump. A buyer who cannot pay for `ready` or `refund` loses the payment at T1.
7. **Give a claim or refund ample gas, and ask for no estimate.** It succeeds even if the payment inside it fails for
   lack of gas, and a node's estimate is the smallest amount with which it succeeds. The estimate also shows the secret
   to the node. So the program sets a fixed, high limit, plus the part for Ethereum that Arbitrum adds. Gas that is left
   over costs nothing. If no `PaidOut` came, the program calls `payout`.
8. **Trust only the user's own Ombre node.** It must be synchronized, report the right `nettype`, and have the right
   block 0. A private chain can imitate all of that, so each release also names a recent block that the node must have.
9. **Bound what the other side proposes.** Times, amounts, fees and confirmations outside the program's own limits end
   the talks before any key is made.
10. **Keep secrets off the command line.** `ombred` and `ombre-wallet-rpc` take their login from the variable
    `RPC_LOGIN`. They tie a login to one TCP connection.
11. **One profile for each chain.** The chain ID, the factory, the tokens, T1, T2, the rule for finality and the habits
    of single tokens are in one place for each EVM chain, and nowhere else in the program.

## 10. Payments on Arbitrum One (chain ID 42161)

The program accepts these and nothing else. It knows a token by its address, never by its name.

| | Address | Decimals | Can the issuer freeze it? | Source |
| :--- | :--- | ---: | :--- | :--- |
| ETH | none | 18 | no | |
| USDC | `0xaf88d065e77c8cC2239327C5EDb3A432268e5831` | 6 | yes | [Circle](https://developers.circle.com/stablecoins/usdc-contract-addresses) |
| USDT (USDT0) | `0xFd086bC7CD5C481DCC9C85ebE478A1C0b69FCbb9` | 6 | yes | [USDT0](https://github.com/Everdawn-Labs/usdt0-audit-reports/blob/main/DEPLOYMENTS.md) |
| DAI | `0xDA10009cBd5D07dd0CeCc66161FC93D7c9000da1` | 18 | no | [Sky, formerly Maker](https://github.com/makerdao/arbitrum-dai-bridge#mainnet) |
| USDS | `0x6491c05A82219b8D1479057361ff1654749b876b` | 18 | not today, but the contract can be changed | [Sky](https://github.com/sky-ecosystem/spells-mainnet/blob/master/src/test/addresses_arbitrum.sol) |

## 11. Ombre networks

Block 0 and the first byte of an address follow from `src/cryptonote_config.h` in Ombre's source. `nettype` is what a
node reports in `get_info`.

| Network | `nettype` | Block 0 | First byte of an address |
| :--- | :--- | :--- | ---: |
| mainnet | `mainnet` | `2332d5cb4390d0b05b54181b2ee43784092ec963cb417d5c291df69e68832a26` | 7 |
| testnet | `testnet` | `d482cf7fd283590e41da304e6b5c539be31449a59e1c8dcdbf44287eb87f0a1b` | 85 |
| stagenet | `stagenet` | `2c6413edda8886b2d0ee333c9bd5ea126d29686421a0725edc82299831973044` | 109 |
| regtest | `fakechain` | the same as mainnet | 7 |
