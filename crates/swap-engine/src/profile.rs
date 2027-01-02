// SPDX-License-Identifier: BSD-3-Clause
//! Everything that is particular to one EVM chain, and what the user allows. The rest of the engine knows no chain.

use crate::chain::Call;
use swap_keys::{EvmAddress, Network, Role};

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;

/// The asset 0 stands for ETH.
pub(crate) const ETH: EvmAddress = [0; 20];

/// Something that swaps can be paid with. The address alone says what it is, never the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asset {
    /// The name that people know.
    pub name: &'static str,
    /// The token's address, or all zeros for ETH.
    pub address: EvmAddress,
    /// How many digits follow the decimal point.
    pub decimals: u8,
    /// Whether `approve` works only while the allowance is 0, as for USDT on Ethereum.
    pub approve_from_zero: bool,
    /// Whether this is a token for tests: everybody can make as much of it as they want.
    pub for_tests: bool,
}

/// The times for one number of confirmations, in seconds after the opening of the escrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Times {
    /// How many Ombre blocks must follow the block of the OMB payment.
    pub confirmations: u32,
    /// The seller sends the OMB no later than this.
    pub pay: u64,
    /// From here on, the buyer refunds if there is no payment.
    pub missing: u64,
    /// From here on, the buyer refunds if the payment is not confirmed.
    pub decide: u64,
    /// T1
    pub t1: u32,
    /// T2
    pub t2: u32,
}

/// The gas limits of this program's transactions. They are far above what the transactions need, because a claim or
/// refund succeeds even if there is too little gas for the payment inside it. Unused gas costs nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GasLimits {
    /// For `approve` of a token.
    pub approve: u64,
    /// For `open` of the factory.
    pub open: u64,
    /// For `ready`.
    pub ready: u64,
    /// For `claim` and `refund`.
    pub take: u64,
    /// For `payout` and `payoutTo`.
    pub payout: u64,
    /// On Ethereum: for putting a transaction into the inbox.
    pub deposit: u64,
    /// On Ethereum: for forcing the chain to take it out.
    pub force: u64,
}

/// The contracts of the chain on Ethereum. They are the way in if the chain's own way does not work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inbox {
    /// The number that identifies Ethereum.
    pub ethereum: u64,
    /// Takes the transactions of users.
    pub inbox: EvmAddress,
    /// Keeps them in order.
    pub bridge: EvmAddress,
    /// Can be forced to take over what has waited for too long.
    pub sequencer_inbox: EvmAddress,
}

/// One EVM chain. All times are in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainProfile {
    /// The name that people know.
    pub name: &'static str,
    /// The number that identifies the chain.
    pub chain_id: u64,
    /// The Ombre network that goes with it. Real money is never swapped for coins of a test network.
    pub network: Network,
    /// Who signs the checkpoints of that network. These are the lists in `src/checkpoints/signed_checkpoints.cpp` of
    /// Ombre's source, written in the same way and in the same order.
    pub signers: &'static [&'static str],
    /// The contract that opens escrows. Without it, no swap can start.
    pub factory: Option<EvmAddress>,
    /// The way through Ethereum, if the chain has one.
    pub inbox: Option<Inbox>,
    /// What a swap can be paid with.
    pub assets: &'static [Asset],
    /// The smallest amount of OMB in a swap. Much less could be lost among the fees.
    pub least_omb: u64,
    /// The times for each number of confirmations that this program accepts.
    pub times: &'static [Times],
    /// The buyer can open the escrow for this long after the agreement.
    pub open_within: u64,
    /// The buyer's program does not begin with that in the last seconds of this time.
    pub open_margin: u64,
    /// A swap starts only if the clocks of the chain and of this computer differ by no more than this.
    pub clock_tolerance: u64,
    /// A transaction that is in no block after this time goes through Ethereum, too.
    pub stuck_after: u64,
    /// The longest time that this way takes, by the clock of the chain, which may run ahead.
    pub through_ethereum: u64,
    /// The chain may stop for this long without a warning.
    pub outage: u64,
    /// The gas limits.
    pub gas: GasLimits,
    /// A transaction may cost this many times the current price, and the account must have that much.
    pub fee_margin: u32,
    /// Once something is at stake, a transaction may cost this many times the current price, as far as the account has
    /// that much. In the inbox on Ethereum, it must still be worth taking after a day.
    pub urgent_margin: u32,
}

/// Where the factory is on every chain. The address follows from its code (`contracts/deploy`), so nobody can put
/// anything else there.
const FACTORY: EvmAddress = address("2bECC592A977064D925A902243520D00dBc49340");
/// Where the test token is on every test network, for the same reason.
const TEST_USDT: EvmAddress = address("e941187eA6215d71F0B55E17B6592Cc8e319EBC9");

/// Who signs the checkpoints of Ombre's testnet.
const TESTNET_SIGNERS: &str = "1:0:782320480:3:\
    6293bb2d26f8c2578ea6c28da86370112400f9a610b6fc3d4ace9c52021859e0,\
    f5dba4107818526723a32b52e0186f23847c13ab7f8ddcb8b87ed0d03f9df29d,\
    3b1ef6db6ab525e81205eb58b41fcca1ac40168ba4b23de562eeeda648fda38f,\
    94a1915cf80170e47b33c86a1178cf47e54db6d8091c8003d8cacf1f79960bdc,\
    a23519252359c5e06748227223bbb40fc981ddf43b0a6a060c5f1522bc8149c2";

// Without checkpoints, somebody with enough computers can undo an OMB payment. So real money must wait for the signers.
const _: () =
    assert!(ChainProfile::ARBITRUM_ONE.factory.is_none() || !ChainProfile::ARBITRUM_ONE.signers.is_empty());

impl ChainProfile {
    /// Arbitrum One. `docs/protocol.md` explains the values in sections 6 and 10. It names no factory yet, so this
    /// version of the program cannot start a swap with real money. Ombre's mainnet has no checkpoint signers yet.
    pub const ARBITRUM_ONE: Self = Self {
        name: "Arbitrum One",
        chain_id: swap_keys::ARBITRUM_ONE,
        network: Network::Mainnet,
        signers: &[],
        factory: None,
        inbox: Some(Inbox {
            ethereum: 1,
            inbox: address("4Dbd4fc535Ac27206064B68FfCf827b0A60BAB3f"),
            bridge: address("8315177aB297bA92A06054cE80a67Ed4DBd7ed3a"),
            sequencer_inbox: address("1c479675ad559DC151F6Ec7ed3FbF8ceE79582B6"),
        }),
        assets: &[
            token("ETH", "0000000000000000000000000000000000000000", 18),
            token("USDC", "af88d065e77c8cC2239327C5EDb3A432268e5831", 6),
            token("USDT", "Fd086bC7CD5C481DCC9C85ebE478A1C0b69FCbb9", 6),
            token("DAI", "DA10009cBd5D07dd0CeCc66161FC93D7c9000da1", 18),
            token("USDS", "6491c05A82219b8D1479057361ff1654749b876b", 18),
        ],
        least_omb: 100_000_000, // 0.1 OMB
        times: &[times(20, 4, 30, 56), times(60, 8, 34, 60), times(120, 13, 39, 65)],
        open_within: 30 * MINUTE,
        open_margin: 5 * MINUTE,
        clock_tolerance: 10 * MINUTE,
        stuck_after: 10 * MINUTE,
        through_ethereum: 25 * HOUR + 30 * MINUTE,
        outage: 8 * HOUR,
        gas: GasLimits {
            approve: 300_000,
            open: 2_000_000,
            ready: 300_000,
            take: 2_000_000,
            payout: 1_500_000,
            deposit: 600_000,
            force: 1_000_000,
        },
        fee_margin: 5,
        urgent_margin: 1000,
    };

    /// Arbitrum Sepolia, the test network of Arbitrum One, together with Ombre's testnet. Nothing there is worth
    /// anything. The rules and the times are those of Arbitrum One.
    pub const ARBITRUM_SEPOLIA: Self = Self {
        name: "Arbitrum Sepolia",
        chain_id: 421_614,
        network: Network::Testnet,
        signers: &[TESTNET_SIGNERS],
        factory: Some(FACTORY),
        inbox: Some(Inbox {
            ethereum: 11_155_111, // Ethereum's test network Sepolia
            inbox: address("aAe29B0366299461418F5324a79Afc425BE5ae21"),
            bridge: address("38f918D0E9F1b721EDaA41302E399fa1B79333a9"),
            sequencer_inbox: address("6c97864CE4bEf387dE0b3310A44230f7E3F1be0D"),
        }),
        assets: &[
            token("ETH", "0000000000000000000000000000000000000000", 18),
            token("USDC", "75faf114eafb1BDbe2F0316DF893fd58CE46AA4d", 6), // Circle's own for tests
            Asset {
                name: "tUSDT",
                address: TEST_USDT,
                decimals: 6,
                approve_from_zero: true,
                for_tests: true,
            },
        ],
        ..Self::ARBITRUM_ONE
    };

    /// Private chains on one computer: Anvil with the numbers 31337 and 31338, and `ombred --regtest`. Everything else
    /// is as on the test networks, so the whole program can be tried without any network.
    pub const PRIVATE: Self = Self {
        name: "a private chain",
        chain_id: 31_337,
        network: Network::Regtest,
        signers: &[],
        inbox: match Self::ARBITRUM_SEPOLIA.inbox {
            Some(inbox) => Some(Inbox {
                ethereum: 31_338,
                ..inbox
            }),
            None => None,
        },
        ..Self::ARBITRUM_SEPOLIA
    };

    /// The asset with this address.
    pub fn asset(&self, address: &EvmAddress) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.address == *address)
    }

    /// The times for this number of confirmations.
    pub fn times(&self, confirmations: u32) -> Option<&Times> {
        self.times
            .iter()
            .find(|times| times.confirmations == confirmations)
    }

    /// How much gas a transaction may use, with the part that the chain adds for Ethereum. That part changes quickly.
    pub(crate) fn gas_limit(&self, call: Call, data_gas: u64) -> u64 {
        let limit = match call {
            Call::Approve(_) => self.gas.approve,
            Call::Open => self.gas.open,
            Call::Ready => self.gas.ready,
            Call::Claim | Call::Refund => self.gas.take,
            Call::Payout | Call::PayoutTo(_) => self.gas.payout,
            Call::Deposit(_) => return self.gas.deposit,
            Call::Force(_) => return self.gas.force,
            Call::Errand => return 0, // each one has its own
        };
        limit.saturating_add(data_gas.saturating_mul(self.fee_margin.into()))
    }

    /// The ETH that the account on Ethereum must hold before a transaction may rely on the way through it: for both
    /// steps, at twice the current price.
    pub fn passage_reserve(&self, gas_price: u128) -> u128 {
        let gas = u128::from(self.gas.deposit.saturating_add(self.gas.force));
        gas.saturating_mul(gas_price).saturating_mul(2)
    }

    /// The ETH that an account must hold for the fees of all transactions that one side may need in a swap, with or
    /// without the approvals of a token.
    pub fn fee_reserve(&self, role: Role, approvals: bool, gas_price: u128, data_gas: u64) -> u128 {
        let mut calls = match role {
            Role::Buyer => vec![Call::Open, Call::Ready, Call::Refund, Call::Payout],
            Role::Seller => vec![Call::Claim, Call::Payout],
        };
        if approvals {
            calls.extend([Call::Approve(0); 2]);
        }
        let gas = calls.iter().fold(0u128, |sum, call| {
            sum.saturating_add(self.gas_limit(*call, data_gas).into())
        });
        gas.saturating_mul(gas_price)
            .saturating_mul(self.fee_margin.into())
    }
}

/// What the user allows. Nothing that the other side sends can change it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The largest amount of OMB in one swap.
    pub omb_per_swap: u64,
    /// The most swaps at the same time.
    pub swaps: usize,
    /// Pairs of an amount of OMB and the least confirmations from that amount on.
    pub confirmations: Vec<(u64, u32)>,
}

impl Limits {
    /// The least confirmations that the user wants for this amount.
    pub fn least_confirmations(&self, omb_amount: u64) -> u32 {
        let applies = self.confirmations.iter().filter(|(from, _)| *from <= omb_amount);
        applies
            .map(|(_, confirmations)| *confirmations)
            .max()
            .unwrap_or(0)
    }
}

/// One line of the table in section 6 of `docs/protocol.md`, in hours.
const fn times(confirmations: u32, decide: u64, t1: u32, t2: u32) -> Times {
    Times {
        confirmations,
        pay: HOUR + 30 * MINUTE,
        missing: HOUR + 40 * MINUTE,
        decide: decide * HOUR,
        t1: t1 * 3600,
        t2: t2 * 3600,
    }
}

const fn token(name: &'static str, text: &str, decimals: u8) -> Asset {
    Asset {
        name,
        address: address(text),
        decimals,
        approve_from_zero: false,
        for_tests: false,
    }
}

const fn address(text: &str) -> EvmAddress {
    let text = text.as_bytes();
    assert!(text.len() == 40, "an address has 40 hexadecimal digits");
    let mut address = [0; 20];
    let mut i = 0;
    while i < 20 {
        address[i] = digit(text[2 * i]) << 4 | digit(text[2 * i + 1]);
        i += 1;
    }
    address
}

const fn digit(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => panic!("not a hexadecimal digit"),
    }
}
