# The Ombre Exchange protocol, version 1

This is a draft, and nobody outside the project has reviewed it. `crates/swap-keys` implements sections 2 to 4, and
`contracts` implements section 5. `crates/swap-engine` decides everything as sections 6 to 9 say, and
`crates/swap-nodes` connects it to the nodes of both chains and checks the signed checkpoints of Ombre.
`crates/ombre-exchange` is the program that people use. This version of it works on test networks only.

## 1. The idea

Two people swap OMB for ETH or a stablecoin:

- the **buyer** pays ETH or a stablecoin on Arbitrum One and gets OMB;
- the **seller** pays OMB and gets ETH or a stablecoin.

Either one can publish the offer (the maker) or accept it (the taker). The steps are the same, but the risk is not: see
the end of section 8.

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

**Ombre's wallet cannot replace this check.** Both sides give the joint address and its keys to `generate_from_keys` of
`ombre-wallet-rpc`. Since Ombre's commit 3.18 (`9ce153fe7`), it refuses keys that do not belong to the address. The
error is -1, `view secret key does not match main address` or `spend secret key does not match main address`. It then
makes no wallet, and the open one stays open. Two gaps are left:

- Whoever only watches the address has no spend key yet. The wallet then checks the view key alone, and does not notice
  a wrong spend key in the address.
- Older versions accept any address together with any keys, and answer with the address that they were given.

So the program computes the joint address itself from the public shares and the view shares. It never takes it from the
wallet or from the other side.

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
| `payoutTo(terms, recipient)` sends it to another address | the one who claimed or refunded | after a claim or refund |

| Whose turn it is | Before `ready` | After `ready` |
| :--- | :--- | :--- |
| Before T1 | the buyer can refund | the seller can claim |
| From T1, before T2 | the seller can claim | the seller can claim |
| From T2 | the buyer can refund | the buyer can refund |

- **Opening.** Only the buyer can open the escrow, because the payment is taken from the account that calls the
  factory. The call names the earliest and the latest time at which it may run. Arbitrum's blocks may be dated up to
  24 hours behind the real time, and without this limit an escrow could open with most of T1 already gone. The factory
  refuses terms without a seller, an amount, a deal ID or two different keys, and accepts only 0 < T1 < T2.
- **Ready.** `ready` tells the seller that the OMB has arrived.
- **Secrets.** The contract accepts a secret `s` only if `0 < s < L` and the hash of the encoded point `s*G` equals the
  commitment. It computes the point itself, on Ombre's own curve. The known ETH-XMR swaps need a proof across two
  curves instead; this one does not. The events `Claimed(b)` and `Refunded(a)` publish the secret for the other side.
- **Final.** A claim or refund is final, even if the payment fails, for example because the token is paused. `payout`
  repeats it later, to the same address. Without this rule, a failed claim would publish the seller's secret and
  still leave the payment to the buyer. Only the event `PaidOut` shows that the payment has left the escrow.
- **Another address.** Some accounts can never receive the payment, for example a contract that refuses ETH. Then the
  one who claimed or refunded can send it elsewhere with `payoutTo`, and nobody else can. The other side loses nothing
  by that.
- **ETH** is sent with all the gas that is left, because accounts may contain code (EIP-7702). The answer of such an
  account is not read, so it cannot stop a claim.
- **Everything goes to one side.** A payment is all that the escrow holds. So a token whose balances change later
  cannot leave a rest behind.
- **Frozen factory.** If an issuer freezes the factory, no new swap can open with that token. Open escrows do not need
  the factory.

The contracts are the same on every EVM chain with the Cancun upgrade: assets, amounts and time limits come with the
terms. The factory needs the precompiled contract for modular exponentiation (EIP-198) and cannot be created on a chain
where the key check does not work.

**The address of the factory** is the same on every chain: `0x2bECC592A977064D925A902243520D00dBc49340`. It gets there
through the [deterministic deployment proxy](https://github.com/Arachnid/deterministic-deployment-proxy) at
`0x4e59b44847b379578588920cA78FbF26c0B4956C`, a contract that is on most chains and does nothing else. The address
follows from the code in `contracts/deploy/EscrowFactory.hex` and the salt 0 (EIP-1014). So anybody can put the factory
on a chain, for about 2,540,000 gas, and nobody can put anything else at this address. The program does not look for a
factory anywhere else. It knows this one on the test networks (section 10), and none on Arbitrum One yet.

With simple test tokens, opening costs 117,000 to 162,000 gas, `ready` 37,000, and a claim or refund 174,000 to 248,000.
The last figure depends on the secret: each 1 in its binary form adds a step. Ethereum's next upgrade, Glamsterdam,
makes new storage and new accounts more expensive. It is planned for 26 January 2027, and its rules for contracts are
called Amsterdam. After it, opening costs 432,000 to 571,000, and a claim or refund up to 406,000. The contracts contain
no fixed amount of gas, so new prices do not break them.

## 6. Time limits on Arbitrum One

These limits belong to the chain and not to the contract. Another chain needs its own, and its own rule for when a
payment there is final. All times count from the opening of the escrow. For 20 confirmations they are:

| | Value | Reason |
| :--- | :--- | :--- |
| Confirmations | 20 | Monero had to undo 18 blocks in September 2025. Ten would not have been enough. |
| Wait for 1 + 20 blocks | 21 minutes on average | 99.9% are done after 38 minutes, or 2.5 hours if the hash rate drops to a quarter |
| Wait for a signed checkpoint | 6 to 10 minutes | Ombre's signers decide on every fifth block, once five more are on top of it (section 9, rule 23) |
| The seller sends the OMB | within 1.5 hours | 30 minutes until Ethereum has finalized the escrow, and 1 hour in reserve |
| The buyer gives up without a payment | after 1 hour and 40 minutes | 10 minutes for a payment that is on its way |
| The buyer decides | within 4 hours | these 1.5 hours, and 2.5 hours for the blocks and the checkpoint |
| T1 | 30 hours | 4 hours, 30 minutes to act, 24.5 hours until a transaction can be forced in through Ethereum, and 1 hour that Arbitrum's clock may run ahead |
| T2 | 56 hours | T1, 30 minutes to act, and the same 25.5 hours |

Arbitrum One lets a transaction be forced in after 7,200 Ethereum blocks. That is 24 hours, and a little more because
Ethereum misses some blocks.

More confirmations take more time, so the other times move, too. The program knows three steps:

| Confirmations | Average wait | The buyer decides | T1 | T2 |
| ---: | :--- | :--- | :--- | :--- |
| 20 | 21 minutes | within 4 hours | 30 hours | 56 hours |
| 60 | 1 hour | within 8 hours | 34 hours | 60 hours |
| 120 | 2 hours | within 13 hours | 39 hours | 65 hours |

**Two deadlines.** Arbitrum One can stop, or leave a transaction out. Until the safe deadline there is still enough time
to force the transaction in through Ethereum. After it, everything relies on Arbitrum One.

| | Safe deadline | Last moment, if Arbitrum One works |
| :--- | :--- | :--- |
| The buyer's `ready` or `refund` | T1 minus 25.5 hours: hour 4.5 | T1: hour 30 |
| The seller's `claim` | T1 plus 30 minutes: hour 30.5 | T2 minus 8 hours: hour 48 |

The safe deadlines are in real time. They already contain the hour that Arbitrum's clock may run ahead, so that clock
must not be used for them. For everything else, the later one of Arbitrum's clock and the computer's own counts.

**T1 and T2 must have passed for good.** Arbitrum's sequencer can undo a block until Ethereum has finalized it, and it
can date a new block up to 24 hours back. So T1 or T2 has passed only when a final block says so. If the seller sent the
claim earlier, a dishonest sequencer could still let the buyer refund first, and the buyer would know `b`. Only while
Arbitrum One makes no blocks at all does the time of Ethereum's last final block count instead. The next block is then
one that Ethereum forces in, and it cannot be dated before that. A final block is 15 to 20 minutes old, so the seller
claims at about hour 30.3 if the buyer has disappeared.

**A claim that comes too late is worse than none.** After T2 it fails, but it has published `b`. The buyer can then take
the payment back and collect the OMB as well. So the seller sends no claim in the last 8 hours before T2, and waits for
the buyer's refund, which publishes `a`.

Before T1 the buyer has the same problem, but only once the OMB has arrived. In the last 8 hours before T1 the buyer
then does not refund, and calls `ready`, which contains no secret. As long as no OMB has arrived, `a` is worth nothing,
and the buyer refunds until T1 in every possible way.

Why 8 hours: in January 2022, Arbitrum One was down for about 7 hours
([report](https://cryptoslate.com/ethereums-arbitrum-network-suffers-a-temporary-outage/)).

## 7. The steps

1. The two programs exchange four messages (see below). Then both have the same deal and the same joint address. After
   that, they send each other nothing any more. Everything else happens on the two chains.
2. Before a side sends its keys, it saves its shares. After it has got the other side's keys, it checks them.
3. The buyer opens the escrow and pays into it, at most 30 minutes after the agreement. Neither side pays anything
   while Ombre's checkpoint signers are not at work.
4. The seller waits until Ethereum has finalized the opening, and checks the escrow. Its address must follow from the
   agreed terms, the factory's event `Opened` must name it with these terms, it must be open, and it must hold at least
   the agreed amount. More is fine, because anybody can send something to that address. Then the seller sends the OMB to
   the joint address in one payment, at most 1.5 hours after the opening.
5. The buyer waits for the confirmations and for a signed checkpoint, checks the payment (section 9) and calls `ready`,
   or refunds. The second table below says when.
6. The seller waits until Ethereum has finalized `ready`, and claims with `b`.
7. The buyer computes the spend key `a + b mod L` and sends the OMB on to the buyer's own wallet.

**The connection.** The maker's program listens on 127.0.0.1 only. Tor makes this port reachable for others under an
onion address. The taker's program connects through Tor as well, which encrypts everything on the way. So neither side
learns where the other one is. Each message has its length in front, in 4 bytes, and none is longer than 256 KiB. The
maker waits 30 seconds for message 1. After that, both programs end the connection if the other side is silent for 3
minutes.

**The offers.** As soon as somebody connects, the maker sends the list of offers: the byte 1 for this version, the chain
ID (8 bytes), and 57 bytes for each offer. These are what the maker does (1: buy OMB, 2: sell OMB), the token (20), the
price (16), the least and the most OMB (8 each) and the confirmations (4). The price is that of one OMB, in units of
10^-18 of the token. The payment for an amount of OMB is rounded up to the smallest unit of the token, so both programs
come to the same number, and message 1 names it. If the maker has no free account or no backup that works, the list is
empty. The taker sends message 1 only if the list still has the offer that the user has chosen.

**The messages.** Each one starts with the byte 1 for this version, its number as one byte, the deal ID, and the
Keccak-256 hash of the message before it. In the first message, the deal ID and the hash are zeros. Numbers are
big-endian, except `v` and `w`, which are in Ombre's little-endian bytes. The role is 1 for the buyer and 2 for the
seller, and a text has its length in front, in 8 bytes.

| | From | Content after these 66 bytes |
| ---: | :--- | :--- |
| 1 | the taker | role of the taker (1 byte), OMB amount (8), token (20), token amount (16), confirmations (4), the taker's address (20) and random value (32) |
| 2 | the maker | the maker's address (20) and random value (32), and the time by which the escrow must be open, in seconds since 1970 (8) |
| 3 | the buyer | `A` (32), the proof for it (64) and `v` (32) |
| 4 | the seller | `B` (32), the proof for it (64) and `w` (32), then three texts: the joint address, the main address of the seller's wallet, and the proof that the seller has the OMB |

T1, T2, the factory and the networks are in no message, because each program takes them from its own settings. If the
two programs have different ones, the deal IDs differ, and the talk ends. The buyer sends the keys first, because
message 4 shows some of the seller's coins.

**What the buyer does before T1.** The times are those for 20 confirmations.

| The payment | Until 1 h 40 min | Until hour 4 | Until hour 22 | Until T1 |
| :--- | :--- | :--- | :--- | :--- |
| is not there, or is wrong | wait | refund | refund | refund |
| is in no block yet | wait | wait | refund | refund |
| has too few confirmations, or no checkpoint yet | wait | wait | refund | wait |
| has the confirmations and a checkpoint | `ready` | `ready` | `ready` | `ready` |
| cannot be seen, because the own Ombre node does not work | wait | wait | refund | refund |

**The proof that the seller has the OMB** comes from `get_reserve_proof` of `ombre-wallet-rpc`. The message in it is the
text `Ombre Exchange v1 reserve:`, followed by the deal ID as 64 lower-case hex digits, so the proof is worth nothing in
another deal. The buyer checks it with `check_reserve_proof`: `total` minus `spent` must be at least the agreed amount.

Such a proof tells the buyer more than that. It names the main address of the wallet, even if the OMB are in another
account or a subaddress of it. It shows the full amount of each output that it uses, which is usually more than the
agreed amount. And whoever has the proof can see later when these outputs are spent. So the seller keeps a separate
wallet for swaps, moves only the OMB for sale into it, and never proves everything (`all`).

## 8. When something goes wrong

| What happens | Who acts | Result |
| :--- | :--- | :--- |
| No OMB arrives, or the wrong amount | The buyer refunds after 1 hour and 40 minutes | Each side has its own coins |
| The buyer refunds after the OMB arrived | The seller uses `a` to take the OMB back | Each side has its own coins |
| Ombre's checkpoint signers stop after the OMB were sent | The buyer refunds after 4 hours, and the seller uses `a` | Each side has its own coins |
| The buyer disappears after the OMB arrived | The seller claims from T1 | The swap is complete. The buyer can collect the OMB at any later time |
| The seller misses the last moment for a claim | The buyer refunds from T2 | Each side can take its own coins back. The OMB stays locked until the buyer acts |
| The issuer freezes the escrow before the OMB are sent | The seller does not send them | The seller has lost nothing. The buyer's payment stays in the escrow until the issuer lets it go |
| The issuer freezes the escrow before the claim | The seller does not claim. The buyer refunds from T2, which publishes `a` | The seller takes the OMB back. The buyer's payment stays in the escrow until the issuer lets it go |
| **The buyer is offline from the payment until T1** | A dishonest seller claims at T1, without having paid | **The buyer loses the payment** |

The protocol relies on both chains:

- **Ombre:** the blocks up to a signed checkpoint stay. Otherwise the buyer can lose the OMB after the seller's claim.
  Confirmations alone cannot promise that: anybody can rent servers by the hour, and while few people mine Ombre, it
  does not take many of them to overtake the network. But no node undoes a signed block, however much work another chain
  has. Whoever has more computers than all miners together can only keep the signers from deciding. Then the swaps wait,
  and what was paid goes back.
- **The signers:** nobody has the keys of three of them. With these, a dishonest seller could sign a chain that only the
  buyer's node gets to see. He would have to vote for it in public as well, in the contract on Algorand. Ombre's testnet
  has five signers, and today one person runs all of them. **Ombre's mainnet has none yet.** So there the swaps stay
  switched off, and the program cannot even be built with a factory on Arbitrum One before it knows them.
- **Arbitrum One:** every transaction gets in after about 24 hours, if necessary through Ethereum, and contracts do what
  their code says. Arbitrum's Security Council can change both at once. It froze stolen coins twice in 2026: 30,766 ETH
  in [April](https://forum.arbitrum.foundation/t/security-council-emergency-action-21-04-2026/30803), and 8,426 ETH and
  74.6 million ARB in [October](https://forum.arbitrum.foundation/t/security-council-emergency-action-30-10-2026/31625).

**The buyer can wait and see.** When the OMB is locked, the buyer can still choose until T1 whether to swap or to
refund. In the meantime the price can move, and the seller's OMB cannot. The choice costs the buyer nothing but the
fees.

So it matters who publishes offers:

- A **seller** who publishes an offer gives this choice, for 30 hours or more, to everybody who accepts it. And somebody
  who accepts but never pays holds up one of the seller's swaps for about 50 minutes.
- A **buyer** who publishes an offer risks less. If the seller never sends the OMB, the buyer refunds after 1 hour and
  40 minutes, and has lost only the fees for approving, opening and refunding. That is 300,000 to 400,000 gas, or
  600,000 to 900,000 on Ethereum after Glamsterdam.

## 9. Rules for the program

1. **Save first.** Secrets, the deal, the other side's shares, every signed transaction and every deadline are on disk
   before the message or transaction that depends on them is sent. The database is SQLite with a rollback journal and
   `synchronous=EXTRA`. With the usual setting, a power cut can undo the last entry.
2. **One share, one deal.** A spend share is never used twice. It leaves the program only inside a claim or refund, and
   never in a message to the other side.
3. **Wait until it is final.** A block counts as final only when two independent sources say that Ethereum has finalized
   it. The seller sends OMB only when the escrow's opening is final. No secret is sent because of a block that can still
   be undone. So the seller claims only when `ready` is final, or when T1 has passed for good (section 6), and the buyer
   waits for T2 in the same way. A claim or refund is finished only when it is final too. Until then the program watches
   it, and sends it again if it disappears.
4. **Check the OMB payment.** The joint address must hold one output of exactly the agreed amount, with `unlock_time` 0,
   the agreed confirmations and a signed checkpoint (rule 23). Ombre's nodes do not relay a payment with another
   `unlock_time`, but a miner can still put one into a block, and the buyer could then not spend it for years. Newly
   mined coins always have another `unlock_time`, so they do not count either. The program computes the joint address
   itself (section 4). It asks the wallet for everything that has ever arrived there (`transfer_type` is `all`), because
   the payment still counts when the buyer has collected it. Whoever knows the address can also send something small
   there at any time. So the program sends each output on by itself, the largest one first, and leaves there what is
   worth less than 0.01 OMB or a hundredth of the rest. It compares the heights of the wallet and the node, because a
   wallet shows a payment that Ombre has undone until it has read the new blocks. If more than 100 blocks have changed,
   which a signed checkpoint can do after a long pause, a wallet does not follow the node by itself. Then the program
   lets it read everything again. And the wallet for the joint address remembers no rings. If Ombre undoes a payment
   that was already collected, and it gets into another block, a wallet that finds its old ring cannot spend it again.
5. **A failed transaction publishes its secret too.** No claim or refund is sent after its last moment in section 6, and
   none while Arbitrum One makes no blocks, except through Ethereum before the safe deadline. Only a refund before any
   OMB has arrived is always harmless. Once a secret is out, holding back protects nothing any more. Then the program
   tries every way until T1 or T2.
6. **`ready` or refund, never both.** Before T1, the buyer signs only one of the two and stays with it. If Arbitrum One
   stops, a `ready` that is out can get into a block hours later. If the buyer had tried a refund in the meantime, `a`
   would be public, and the seller could take the payment and the OMB.
7. **Go through Ethereum if necessary.** If a transaction is in no block after 10 minutes, the program also puts the
   same signed transaction into Arbitrum's Delayed Inbox on Ethereum (section 10). It does not wait that long if
   Arbitrum One makes no blocks, or shortly before the safe deadline. After 7,200 blocks there, anybody can force the
   transaction in. **So the program must run again a day later.** Its Ethereum node tries that call first, without
   sending it. If it would still fail, the program waits, and does not pay for nothing.
   - **Who pays.** The two steps need about 90,000 and 140,000 gas on Ethereum. One account there pays for all swaps. A
     transaction relies on this way only if that account can pay for both gas limits, 1,600,000 gas together, at twice
     the current price. Without that, the swap relies on Arbitrum One alone.
   - **Nothing is paid twice.** The transactions on Ethereum are in the journal like all others, so the program finds
     them again after a restart. Only if a transaction has left the inbox and is in no block half an hour later, it had
     no effect, and goes in once more.
   - **The fee must still be enough a day later.** Otherwise Arbitrum One drops the transaction. So `ready`, `claim`,
     `refund` and the payments allow 1,000 times the current price, as far as the account has that much. The account
     still pays only the price of the block.
8. **One transaction at a time.** The program signs every transaction with the account's next number on the chain. So of
   all its transactions that are in no block yet, only one can ever run. Every unfinished swap has an account of its
   own, so that no swap can hold up another one. When a swap is over, the next one can use its account, and the ETH that
   is left there for fees.
9. **Ask the chain whose turn it is.** Its clock decides, and it can be behind the real time. So the program calls
   `turn(terms)` before `ready`, `claim` and `refund`, computes the answer itself as well, and does nothing if the two
   differ.
10. **Keep ETH for the fees.** Before a swap starts, each side's account must hold enough ETH for every transaction that
    side may need, on top of the payment. That means their full gas limits at five times the current price or more,
    because fees can jump. A buyer who cannot pay for `ready` or `refund` loses the payment at T1.
11. **Give a claim or refund ample gas, and ask for no estimate.** It succeeds even if the payment inside it fails for
    lack of gas, and a node's estimate is the smallest amount with which it succeeds. The estimate also shows the secret
    to the node. So the program sets a fixed, high limit, plus the part for Ethereum that Arbitrum adds. Gas that is
    left over costs nothing. If no `PaidOut` came, the program calls `payout`. If that keeps failing, because the
    account cannot receive the payment, the user can name another address, and the program calls `payoutTo`.
12. **Trust only the user's own Ombre node.** It must be synchronized, report the right `nettype`, have the right block
    0, and not pass on the answers of another node. A private chain can imitate all of that, but not the signatures of
    rule 23. On a network without signers, the node must also not refuse a chain with more work: `refused_height` in
    `get_info` must be 0. Ombre's nodes do not follow another chain if that would undo too many blocks. As long as two
    such chains exist, and nobody decides between them, a payment on either of them proves nothing. So no swap begins
    then, no OMB are sent, and no payment counts.
13. **Believe no single source for Arbitrum One.** The program asks two or three independent sources, and nothing counts
    that only one of them shows: the newest block, the newest final one, everything about the swap in both, what the own
    account has, and whether there are new blocks at all. It reads all of that at one certain block, named by its hash.
    With three sources, it goes on even if one of them fails or lies. Every transaction goes to all of them. A source
    must still know the state of the last final block, which is about 20 minutes old. For Ethereum one source is enough:
    a false one can close the way in rule 7 or waste the ETH in the account there, and nothing else. Everything goes
    through TLS, with the root certificates of the computer, unless the source runs on the same computer. Two paths on
    one server are one source, and no message shows a path, because it can contain a key of the user. If the user
    wants that, the program asks all sources through a proxy such as Tor. The proxy then looks up the names, too, so
    nobody else learns them.
14. **Bound what the other side proposes.** Times, amounts, fees and confirmations outside the program's own limits end
    the talks before any key is made.
15. **Only the expected message.** Every message names the deal, its number and the message before it. The program
    accepts only the one that it is waiting for, only once, and only from the side with which the talk began. Anything
    else ends the talk, and after the fourth message none is accepted at all. In May 2026, users of a Monero exchange
    lost about 7,000 XMR ([report](https://www.halborn.com/blog/post/explained-the-retoswap-hack-may-2026)), because its
    program let an unexpected message replace the address of a key holder.
16. **Limit the offers.** Whoever publishes offers sets the largest amount of one swap and the largest number of swaps
    at the same time. The seller's program does not promise the same OMB twice. It makes one OMB payment after the
    other, because two at once could use the same coins.
17. **Keep secrets off the command line.** `ombred` and `ombre-wallet-rpc` take their login from the variable
    `RPC_LOGIN`. They tie a login to one TCP connection. The program starts `ombre-wallet-rpc` itself, twice: for the
    user's wallet, and for the joint addresses. Both get a new random password at every start and listen only on
    127.0.0.1. They end together with the program, even if that is killed.
18. **Never claim from an escrow that cannot pay.** A claim publishes `b` even if the payment inside it fails. So the
    seller sends the OMB, and later the claim, only if the escrow holds the payment and the token lets it go at that
    moment. To find out, the sources try a payment from the escrow to an address that belongs to nobody. That needs no
    secret, and nothing is sent. Here too, two sources must say that it works. If the issuer has frozen the token, the
    seller waits. After T2, the buyer's refund brings the OMB back.
19. **Give up only what nobody can take.** If a payment never leaves the escrow after the claim or refund, the user can
    give the swap up. That frees the account. If the token moves again, the user can take the swap up again.
20. **Everything else waits for the swaps.** The user can send ETH and tokens from the accounts, but not from one that a
    swap is using. The ETH on Ethereum can leave only while there is no swap at all. Each of these errands is one
    transaction, and it is in the journal before it is sent, so that nothing is sent twice.
21. **Copy the journal before anything leaves the program.** If the user has named a folder for a backup (section 11),
    every entry is there before the message or transaction goes out that depends on it. While the backup does not work,
    no new swap begins, and a swap in which this side has paid nothing ends. All others go on.
22. **One profile for each chain.** The chain ID, the factory, the tokens and their habits, all times of section 6, the
    contracts on Ethereum, the gas limits, the reserve for fees and the signers of Ombre's checkpoints are in one place
    for each EVM chain, and nowhere else in the program.
23. **An OMB payment is final when Ombre's signers say so.** They decide on every fifth block of Ombre, once it has five
    more on top, and sign it. `docs/SIGNED_CHECKPOINTS.md` in Ombre's source explains that. The buyer confirms the OMB
    only if they are in a block at or below such a checkpoint. The program checks each one by itself:
    - **The signatures.** The program has its own lists of the signers (section 12), so the node cannot name others. The
      record in `get_checkpoint` must be for the right network, and for the list that is in force at this height. The
      list says how many signatures must count. Today these are three, and two of them must come from signers without a
      bond. A signer with a bond has shown that he owns some OMB, and counts only as long as he does not spend them.
      Only a node with all blocks can tell, so the user's own node must say that he `counts`. Without its word, it
      takes three signers without a bond.
    - **The contract.** The signers vote in a contract on Algorand. Its last decision, or the one before, must be the
      same block. Otherwise the node is cut off from all others. The contract must also have the signers of the list.
      One server is enough to ask, because a false one can only hold a swap back. Of two or three, two must agree. The
      user can switch this check off, and then the signatures are enough.
    - **First the checkpoint, then the wallet.** If Ombre undoes some blocks between these two questions, the payment is
      gone when the program asks for it, and does not count. The other way round, it would.
    - **The signers must be at work.** If the last checkpoint has more than 30 blocks on top, nobody begins a swap, and
      neither side pays. A payment that is on its way has the times of section 6, and goes back if no checkpoint comes.
    - **The end of a swap.** Whoever gets the OMB sends them on from the joint address to their own wallet. The swap is
      over when this transaction has ten blocks on top, and a checkpoint covers it. Without one, it takes 1440 blocks,
      about a day. Ombre's nodes undo a block only for a checkpoint once it has 600 blocks on top and they have had it
      for ten hours. If Ombre undoes the transaction before that, the program sends the OMB on again.

## 10. Payments on Arbitrum One (chain ID 42161)

The program accepts these and nothing else. It knows a token by its address, never by its name.

| | Address | Decimals | Can the issuer freeze it? | Source |
| :--- | :--- | ---: | :--- | :--- |
| ETH | none | 18 | no | |
| USDC | `0xaf88d065e77c8cC2239327C5EDb3A432268e5831` | 6 | yes | [Circle](https://developers.circle.com/stablecoins/usdc-contract-addresses) |
| USDT (USDT0) | `0xFd086bC7CD5C481DCC9C85ebE478A1C0b69FCbb9` | 6 | yes | [USDT0](https://github.com/Everdawn-Labs/usdt0-audit-reports/blob/main/DEPLOYMENTS.md) |
| DAI | `0xDA10009cBd5D07dd0CeCc66161FC93D7c9000da1` | 18 | no | [Sky, formerly Maker](https://github.com/makerdao/arbitrum-dai-bridge#mainnet) |
| USDS | `0x6491c05A82219b8D1479057361ff1654749b876b` | 18 | not today, but the contract can be changed | [Sky](https://github.com/sky-ecosystem/spells-mainnet/blob/master/src/test/addresses_arbitrum.sol) |

Transactions get into Arbitrum One from Ethereum (chain ID 1) through these contracts
([Arbitrum](https://docs.arbitrum.io/arbitrum-essentials/reference/contract-addresses)):

| Contract | Address on Ethereum | What the program needs it for |
| :--- | :--- | :--- |
| Delayed Inbox | `0x4Dbd4fc535Ac27206064B68FfCf827b0A60BAB3f` | `sendL2Message` with the byte 4 and the signed transaction puts it in |
| Bridge | `0x8315177aB297bA92A06054cE80a67Ed4DBd7ed3a` | its event `MessageDelivered` has the values that `forceInclusion` wants |
| Sequencer Inbox | `0x1c479675ad559DC151F6Ec7ed3FbF8ceE79582B6` | `forceInclusion` forces everything in, up to this message |

### The test network: Arbitrum Sepolia (chain ID 421614)

Here, the program swaps with Ombre's testnet, and nothing is worth anything. The rules and all times are those of
Arbitrum One. Ombre's testnet has signers already (section 12).

| | Address | Decimals | Where it comes from |
| :--- | :--- | ---: | :--- |
| ETH | none | 18 | free on many websites (faucets) |
| USDC | `0x75faf114eafb1BDbe2F0316DF893fd58CE46AA4d` | 6 | [Circle](https://developers.circle.com/stablecoins/usdc-contract-addresses), free at its faucet |
| tUSDT | `0xe941187eA6215d71F0B55E17B6592Cc8e319EBC9` | 6 | `contracts/test/TestUsdt.sol`. Everybody can make as much of it as they want |

tUSDT stands for USDT and behaves like the one on Ethereum: `transfer` returns nothing, and an approval can only change
from or to 0. It gets to its address in the same way as the factory (section 5).

The ways in from Ethereum's test network Sepolia (chain ID 11155111) are the Delayed Inbox
`0xaAe29B0366299461418F5324a79Afc425BE5ae21`, the Bridge `0x38f918D0E9F1b721EDaA41302E399fa1B79333a9` and the Sequencer
Inbox `0x6c97864CE4bEf387dE0b3310A44230f7E3F1be0D`
([Arbitrum](https://docs.arbitrum.io/arbitrum-essentials/reference/contract-addresses)). They wait for 7,200 blocks,
too.

## 11. Keys and backup

The program has an Ombre wallet of its own. The 25 words of this wallet are the only secret that the user has to write
down. Two kinds of keys follow from its secret spend key `k`, the 32 bytes as Ombre writes them:

- the secret key of account number `n` on the EVM chains is the Keccak-256 hash of the words
  `Ombre Exchange v1 account`, `k` and `n`. Account 1 also pays on Ethereum;
- the key of the backup is the Keccak-256 hash of the words `Ombre Exchange v1 backup` and `k`.

Nobody can compute `k`, or one of these keys from another one.

The secrets of a swap are random, and they are only in the journal. So the words alone do not save a swap that is going
on. **The backup** is a copy of the journal on another disk, and the words can read it. It begins with the line of text
`Ombre Exchange backup 1, from block N`. The wallet cannot have any OMB before block N, so nobody who restores it has to
read older blocks. Then comes one record for each entry of the journal:

| Content | Bytes |
| :--- | ---: |
| The length of the rest | 4 |
| Random bytes | 12 |
| The entry, encrypted with ChaCha20-Poly1305 (RFC 8439). The first line of the file, with its line end, and the number of the entry (8 bytes, from 0 on) are part of the check | 16 more than the entry |

An entry is the number of the swap (4 bytes), the time in seconds since 1970 (8), and then two parts with the length in
front, in 8 bytes: what kind of entry it is, and its content. Numbers are big-endian. Nobody without the words can read
an entry, change it, or take one out of the middle. Only the last ones can be missing, so the program says how old the
newest one is when it restores a backup.

**An old copy is dangerous.** The program that knows only a part of what has happened can publish a secret at the wrong
moment, or pay twice. So it does not start if its backup knows more than its journal. And two programs must never go on
with the same swaps: whoever restores a backup must not use the old folder again.

## 12. Ombre networks

Block 0 and the first byte of an address follow from `src/cryptonote_config.h` in Ombre's source. `nettype` is what a
node reports in `get_info`.

| Network | `nettype` | Block 0 | First byte of an address |
| :--- | :--- | :--- | ---: |
| mainnet | `mainnet` | `2332d5cb4390d0b05b54181b2ee43784092ec963cb417d5c291df69e68832a26` | 7 |
| testnet | `testnet` | `d482cf7fd283590e41da304e6b5c539be31449a59e1c8dcdbf44287eb87f0a1b` | 85 |
| stagenet | `stagenet` | `2c6413edda8886b2d0ee333c9bd5ea126d29686421a0725edc82299831973044` | 109 |
| regtest | `fakechain` | the same as mainnet | 7 |

**The checkpoint signers** (section 9, rule 23) are in `src/checkpoints/signed_checkpoints.cpp` of Ombre's source. Only
testnet has some yet. This is its first list, from block 0 on. Three of the five signatures are enough, nobody needs a
bond, and the contract is the application `782320480` on Algorand's TestNet.

| Signer | Key |
| ---: | :--- |
| 0 | `6293bb2d26f8c2578ea6c28da86370112400f9a610b6fc3d4ace9c52021859e0` |
| 1 | `f5dba4107818526723a32b52e0186f23847c13ab7f8ddcb8b87ed0d03f9df29d` |
| 2 | `3b1ef6db6ab525e81205eb58b41fcca1ac40168ba4b23de562eeeda648fda38f` |
| 3 | `94a1915cf80170e47b33c86a1178cf47e54db6d8091c8003d8cacf1f79960bdc` |
| 4 | `a23519252359c5e06748227223bbb40fc981ddf43b0a6a060c5f1522bc8149c2` |
