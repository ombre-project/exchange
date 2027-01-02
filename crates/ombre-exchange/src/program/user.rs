// SPDX-License-Identifier: BSD-3-Clause
//! What the user types and reads.

use super::*;

/// The contracts that the program itself can put on a test network.
const FACTORY: &str = include_str!("../../../../contracts/deploy/EscrowFactory.hex");
const TEST_USDT: &str = include_str!("../../../../contracts/deploy/TestUsdt.hex");

impl Program {
    /// Does what the user has typed. Gives false if the program is to end.
    pub(super) fn typed(&mut self, line: &str) -> Result<bool, Stop> {
        match self.question.take() {
            Some(Question::Keys(hidden)) => {
                drop(hidden);
                self.show_secrets(line)?;
            }
            Some(question) if line.trim() == "yes" => self.confirmed(question)?,
            Some(_) => self.show("Nothing was done."),
            None => match Command::read(line, &self.parts.profile)? {
                Some(Command::Exit) => return Ok(false),
                Some(command) => self.obey(command)?,
                None => {}
            },
        }
        Ok(true)
    }

    fn obey(&mut self, command: Command) -> Result<(), Stop> {
        match command {
            Command::Help => self.show(HELP),
            Command::Status => self.status(),
            Command::Offers(address) => self.call(&address.clone(), None, Stage::Asking(address)),
            Command::Take { offer, omb } => self.take(offer, omb)?,
            Command::Swaps => self.show_all(),
            Command::Swap(id) => self.show_one(id)?,
            Command::Cancel(id) => {
                self.engine(|engine, chains| engine.cancel(id, chains.clock))?;
                self.say(&format!(
                    "{}: you have cancelled it, and paid nothing",
                    self.name(id)
                ));
            }
            Command::Payout(id, to) => {
                let record = self.parts.engine.swap(id).ok_or("there is no such swap")?;
                let amount = self.amount(&record.deal().asset, record.deal().asset_amount);
                let (name, to_text) = (self.name(id), show_address(&to));
                let text = format!("If {amount} are still in the escrow of {name}, they go to {to_text}.");
                self.ask(Question::Payout(id, to), &text);
            }
            Command::GiveUp(id) => {
                self.engine(|engine, chains| engine.give_up(id, chains))?;
                self.say(&format!("{}: {}", self.name(id), self.end_of(id)));
            }
            Command::Resume(id) => {
                self.engine(|engine, chains| engine.resume(id, chains.clock))?;
                self.hurry = true;
                self.say(&format!("{} goes on", self.name(id)));
            }
            Command::Withdraw {
                amount,
                asset,
                from,
                to,
            } => self.withdraw(amount, &asset, from, to)?,
            Command::WithdrawOmb { amount, to } => {
                let amount_text = amount.map_or("All OMB".into(), show_omb);
                let text = format!("{amount_text} from your wallet go to {to}.");
                self.ask(Question::Omb(amount, to), &text);
            }
            Command::Keys => {
                self.show(
                    "Whoever sees these secrets can take everything that you have here. Make sure that nobody else \
                     can see your screen. Then type your password.",
                );
                self.question = Some(Question::Keys(Hidden::begin()));
            }
            Command::Deploy => self.deploy()?,
            Command::Mint { amount, account } => {
                let token = self.parts.profile.assets.iter().find(|asset| asset.for_tests);
                let token = token.ok_or("this is no test network")?.address;
                self.begin_errand(self.account(account), Task::Mint { token, amount })?;
            }
            Command::Exit => {}
        }
        Ok(())
    }

    /// Lets the engine do what the user wants.
    fn engine<T>(
        &mut self,
        call: impl FnOnce(&mut Engine, &mut Chains<'_>) -> Result<T, EngineError>,
    ) -> Result<T, Stop> {
        self.with(call)?.map_err(|error| match error {
            EngineError::Journal(_) => Stop::Program(error.to_string()),
            error => error.to_string().into(),
        })
    }

    fn ask(&mut self, question: Question, text: &str) {
        self.show(&format!("{text} Type yes if you want that."));
        self.question = Some(question);
    }

    fn confirmed(&mut self, question: Question) -> Result<(), Stop> {
        match question {
            Question::Take(address, offer, trade) => {
                let role = offer::other(offer.maker);
                let taken = self.with_free_account(|engine, account, chains| {
                    engine.take(role, account, trade.clone(), chains)
                });
                let (account, (talk, first)) = taken?;
                self.call(
                    &address,
                    Some(account),
                    Stage::Taking(offer, Box::new(talk), first),
                );
            }
            Question::Payout(id, to) => {
                self.engine(|engine, chains| engine.pay_out_to(id, to, chains.clock))?;
                self.hurry = true;
                self.say(&format!(
                    "{}: the payment goes to {}",
                    self.name(id),
                    show_address(&to)
                ));
            }
            Question::Errand(errand) => self.do_errand(errand)?,
            Question::Omb(amount, to) => {
                let engine = &self.parts.engine;
                let sells = |id| engine.swap(id).is_some_and(|swap| swap.role() == Role::Seller);
                if engine.unfinished().into_iter().any(sells) {
                    return Err("a swap may need these OMB. Wait until it is over".into());
                }
                let sent = self.parts.ombre.send_omb(&to, amount);
                let sent =
                    sent.map_err(|error| format!("{}. Look at status before you try it again", error.0))?;
                for txid in sent {
                    self.say(&format!(
                        "OMB go to {to} with the transaction {}",
                        &hex(&txid)[2..]
                    ));
                }
            }
            Question::Keys(_) => {}
        }
        Ok(())
    }

    pub(super) fn show_offers(&self, offers: &[Offer]) {
        if offers.is_empty() {
            return self.show("There are no offers now. Try it again later.");
        }
        for (number, offer) in (1..).zip(offers) {
            self.show(&format!("{number}. {}", offer.show(&self.parts.profile)));
        }
        self.show(
            "This is what the other side does. To take an offer, type take N AMOUNT, for example take 1 10.",
        );
    }

    /// Shows what an offer means for this much OMB, and asks whether the user wants that.
    fn take(&mut self, number: usize, omb: u64) -> Result<(), Stop> {
        let (address, offers) = self.found.as_ref().ok_or("first ask somebody for offers")?;
        let offer = number.checked_sub(1).and_then(|place| offers.get(place));
        let offer = *offer.ok_or(format!("there is no offer {number} in the last list"))?;
        let profile = &self.parts.profile;
        let trade = offer.trade(omb, profile);
        let trade = trade.ok_or(format!("the offer is: {}", offer.show(profile)))?;
        let usual = match trade.confirmations / 60 {
            0 => "an hour".to_owned(),
            hours => format!("{} hours", hours + 1),
        };
        let longest = profile
            .times(trade.confirmations)
            .map_or(0, |times| times.t2 / 3600 + 1);
        let text = format!(
            "You {}. If both sides are there, this takes about {usual}. If the other side stops in between, it can \
             take {longest} hours until both have back what they paid. This program must run until the swap is over.",
            self.describe(offer::other(offer.maker), &trade)
        );
        self.ask(Question::Take(address.clone(), offer, trade), &text);
        Ok(())
    }

    fn withdraw(
        &mut self,
        amount: Option<u128>,
        asset: &Asset,
        from: From,
        to: EvmAddress,
    ) -> Result<(), Stop> {
        let (number, on_ethereum) = match from {
            From::Account(number) => (number, false),
            From::Ethereum => (1, true),
        };
        let account = self.account(number);
        if to == account {
            return Err("this is the same account".into());
        }
        let task = if asset.address == ETH {
            Task::SendEth { to, amount }
        } else if on_ethereum {
            return Err("only ETH can be there".into());
        } else {
            let amount = match amount {
                Some(amount) => amount,
                None => {
                    let found = self
                        .parts
                        .evm
                        .balances(&account, &[asset.address])
                        .map_err(|error| error.0)?;
                    found.assets.first().copied().unwrap_or(0)
                }
            };
            if amount == 0 {
                return Err(format!("account {number} has no {}", asset.name).into());
            }
            Task::SendToken {
                token: asset.address,
                to,
                amount,
            }
        };
        let errand = Errand {
            account,
            on_ethereum,
            task,
        };
        let text = format!("You {}.", self.describe_errand(&errand));
        self.ask(Question::Errand(errand), &text);
        Ok(())
    }

    /// Puts the contracts on a test network, one after the other.
    fn deploy(&mut self) -> Result<(), Stop> {
        let profile = self.parts.profile;
        let token = profile.assets.iter().find(|asset| asset.for_tests);
        let (factory, token) = profile.factory.zip(token).ok_or("this is no test network")?;
        for (name, address, code) in [
            ("the factory", factory, FACTORY),
            (token.name, token.address, TEST_USDT),
        ] {
            if self.parts.evm.has_contract(&address).map_err(|error| error.0)? {
                self.show(&format!("There is {name} already, at {}", show_address(&address)));
                continue;
            }
            // Everybody can do this, and the contract always comes to the same address.
            let code = from_hex(code).filter(|code| swap_keys::deployed(&CREATE2_PROXY, code) == address);
            let code = code.ok_or("the program does not have the right code")?;
            self.begin_errand(self.account(1), Task::Create { code })?;
            self.show(&format!(
                "This puts {name} at {}. When it is done, type deploy again to see what else is missing.",
                show_address(&address)
            ));
            return Ok(());
        }
        Ok(())
    }

    fn begin_errand(&mut self, account: EvmAddress, task: Task) -> Result<(), Stop> {
        self.do_errand(Errand {
            account,
            on_ethereum: false,
            task,
        })
    }

    fn do_errand(&mut self, errand: Errand) -> Result<(), Stop> {
        let id = self.engine(|engine, chains| engine.begin_errand(errand, chains))?;
        self.say(&format!("{}: you {}", self.name(id), self.what(id)));
        self.hurry = true;
        Ok(())
    }

    // ------------------------------------------------------------------------------------------ Overviews

    pub(super) fn status(&mut self) {
        let profile = self.parts.profile;
        let network = (profile.network.nettype(), profile.network.genesis());
        let node = self.parts.ombre.node();
        self.show(&match &node {
            Err(error) => format!("Ombre: {error}"),
            Ok(node) if (&*node.nettype, node.genesis) != network => {
                format!("Ombre: your node belongs to another network, {}", node.nettype)
            }
            Ok(node) if !node.synchronized => {
                format!("Ombre: your node has {} blocks, and there are more", node.height)
            }
            Ok(node) => format!("Ombre: your node has all {} blocks", node.height),
        });
        if let Ok(node) = node {
            let text = match self.parts.ombre.fixed() {
                Err(error) => Some(format!("{}. Without them, no swap can begin", error.0)),
                Ok(fixed) => fixed.map(|fixed| {
                    let at_work = if node.is_settled(Some(fixed)) {
                        ""
                    } else {
                        ". That is too old: the signers are not at work, so no swap can begin"
                    };
                    format!("Ombre's signed checkpoints: everything up to block {fixed} is final{at_work}")
                }),
            };
            if let Some(text) = text {
                self.show(&text);
            }
        }
        let (funds, address) = (self.parts.ombre.funds(), self.parts.ombre.address());
        self.show(&match funds.and_then(|funds| Ok((funds, address?))) {
            Ok(((all, now), address)) => {
                let now = if now < all {
                    format!(", {} of that now", show_omb(now))
                } else {
                    String::new()
                };
                format!("Your wallet: {}{now}, at {address}", show_omb(all))
            }
            Err(error) => format!("Your wallet: {error}"),
        });

        let place = Place {
            clock: now(),
            account: self.account(1),
            asset: ETH,
            factory: profile.factory.unwrap_or_default(),
            escrow: None,
        };
        let view = self.parts.evm.look(&place);
        match &view {
            Err(error) => self.show(&format!("{}: {error}", profile.name)),
            // It works without them, but the user should know.
            Ok(_) => {
                for problem in self.parts.evm.problems() {
                    self.show(&format!("{}: a problem with {problem}", profile.name));
                }
            }
        }
        let assets: Vec<EvmAddress> = profile.assets.iter().map(|asset| asset.address).collect();
        for account in self.known_accounts() {
            let mut line = self.account_name(&account);
            if view.is_ok() {
                line += &match self.parts.evm.balances(&account, &assets) {
                    Ok(found) => {
                        let amounts = assets.iter().zip(found.assets);
                        let amounts = amounts.map(|(asset, amount)| self.amount(asset, amount));
                        format!(": {}", amounts.collect::<Vec<_>>().join(", "))
                    }
                    Err(error) => format!(": {error}"),
                };
            }
            if self.parts.engine.uses(&account) {
                line += ", in use";
            }
            self.show(&line);
        }
        if let Ok(view) = &view {
            self.show_needs(view);
        }

        self.show(&match (&self.parts.backup, &self.backup_problem) {
            (None, _) => {
                "Backup: none. If this disk breaks during a swap, you lose what you have paid".into()
            }
            (Some(_), Some(why)) => format!("Backup: it does not work now: {why}"),
            (Some(backup), None) => format!("Backup: {}", backup.path().display()),
        });
        for offer in &self.parts.settings.offers {
            let port = self.parts.settings.listen;
            self.show(&format!(
                "Your offer at 127.0.0.1:{port}: {}",
                offer.show(&profile)
            ));
        }
        for id in self.parts.engine.unfinished() {
            self.show(&self.line_about(id));
        }
    }

    /// Shows how much ETH a swap needs, and where.
    fn show_needs(&self, view: &EvmView) {
        let profile = &self.parts.profile;
        // More digits than these would only hide what matters.
        let few_digits =
            |wei: u128| show_amount(wei.div_ceil(10u128.pow(12)).saturating_mul(10u128.pow(12)), 18);
        let fees =
            |role, approvals| few_digits(profile.fee_reserve(role, approvals, view.gas_price, view.data_gas));
        self.show(&format!(
            "For the fees, the account of a swap needs {} ETH to buy OMB, and {} ETH to sell them. Most of that stays \
             there",
            fees(Role::Buyer, true),
            fees(Role::Seller, false)
        ));
        if !view.fixed.factory {
            self.show("The contract for the escrows is not on the chain yet. Type deploy to put it there");
        }
        let name = match profile.inbox.map(|inbox| inbox.ethereum) {
            Some(11_155_111) => "Ethereum's test network Sepolia",
            _ => "Ethereum",
        };
        self.show(&match &view.ethereum {
            None => format!("{name}: no answer. Swaps need it if {} stops", profile.name),
            Some(ethereum) => format!(
                "{name}: account 1 has {} ETH there. It needs {} ETH if {} stops during a swap",
                show_amount(ethereum.eth, 18),
                few_digits(profile.passage_reserve(ethereum.gas_price)),
                profile.name
            ),
        });
    }

    fn show_all(&self) {
        let all = self.parts.engine.all();
        if all.is_empty() {
            self.show("There is nothing yet.");
        }
        for id in all {
            self.show(&self.line_about(id));
        }
    }

    /// One line with everything that matters about a swap or errand now.
    fn line_about(&self, id: SwapId) -> String {
        let state = if self.parts.engine.unfinished().contains(&id) {
            self.told.get(&id).cloned().unwrap_or("it has just begun".into())
        } else {
            self.end_of(id)
        };
        format!("{}, you {}: {state}", self.name(id), self.what(id))
    }

    fn show_one(&self, id: SwapId) -> Result<(), Stop> {
        let engine = &self.parts.engine;
        if !engine.all().contains(&id) {
            return Err("there is no such swap".into());
        }
        let mut lines = vec![self.line_about(id)];
        lines.extend(self.facts(id));
        if let Some(record) = engine.swap(id) {
            let deal = record.deal();
            let (own, other) = (record.role(), offer::other(record.role()));
            lines.push(format!(
                "your account: {}",
                self.account_name(&account_of(own, deal))
            ));
            lines.push(format!(
                "their account: {}",
                show_address(&account_of(other, deal))
            ));
            lines.extend(
                record
                    .escrow()
                    .map(|escrow| format!("escrow: {}", show_address(&escrow))),
            );
            lines.extend(
                record
                    .joint_address()
                    .map(|joint| format!("where the OMB wait: {joint}")),
            );
        }
        let going_on = engine.unfinished().contains(&id);
        if let Some(deadlines) = engine.deadlines(id).filter(|_| going_on) {
            for (what, time) in [
                ("the seller sends the OMB until", deadlines.pay),
                (
                    "if the OMB are not final by then, the buyer takes the payment back from",
                    deadlines.decide,
                ),
                (
                    "if the buyer does nothing, the seller can take the payment from",
                    deadlines.t1,
                ),
                (
                    "if the seller does nothing, the buyer can take the payment back from",
                    deadlines.t2,
                ),
            ] {
                lines.push(format!("{what} {}", show_deadline(time, now())));
            }
        }
        self.show(&lines.join("\n    "));
        Ok(())
    }

    /// Shows everything that must stay secret, if this is the password.
    fn show_secrets(&mut self, password: &str) -> Result<(), Stop> {
        if password != self.parts.password.as_str() {
            return Err("this is not the password".into());
        }
        let words = self.parts.ombre.words().map_err(|error| error.0)?;
        let spend_key = self.parts.ombre.spend_key().map_err(|error| error.0)?;
        self.show(&crate::start::about_words(&words, self.parts.height));
        for account in self.known_accounts() {
            let key = Zeroizing::new(hex(&account_key(&spend_key, self.number_of(&account))));
            self.show(&format!(
                "{} has the secret key {}",
                self.account_name(&account),
                *key
            ));
        }
        Ok(())
    }

    /// Reminds the user of what is not finished.
    pub(super) fn say_what_is_open(&mut self) {
        for id in self.parts.engine.unfinished() {
            let text = self
                .at_stake(id)
                .unwrap_or("It goes on when you start the program again".into());
            self.say(&format!("{} is not finished. {text}", self.name(id)));
        }
    }

    // ------------------------------------------------------------------------------------------ Texts

    /// What a swap or errand waits for, and which account is meant.
    pub(super) fn explain_waiting(&self, id: SwapId, what: Waiting) -> String {
        let engine = &self.parts.engine;
        let account = match (engine.swap(id), engine.errand(id)) {
            (Some(record), _) => account_of(record.role(), record.deal()),
            (_, Some(errand)) => errand.errand().account,
            _ => return String::new(),
        };
        match what {
            Waiting::Transaction(Call::Errand) => "waiting for a block with it".into(),
            Waiting::Fees | Waiting::Funds => format!("waiting {what}: {}", self.account_name(&account)),
            Waiting::Frozen | Waiting::NextTry(Call::Payout | Call::PayoutTo(_)) => {
                format!("waiting {what}. If this does not change, payout and give-up can help, see help")
            }
            Waiting::EthereumFees => format!("waiting {what}: {}", self.account_name(&self.account(1))),
            _ => format!("waiting {what}"),
        }
    }

    /// How a swap or errand ended.
    pub(super) fn end_of(&self, id: SwapId) -> String {
        let engine = &self.parts.engine;
        if let Some(errand) = engine.errand(id) {
            return match errand.worked() {
                Some(true) => "done".into(),
                _ if errand.transactions().is_empty() => "cancelled".into(),
                _ => "it did not work. Only the fee is gone".into(),
            };
        }
        let Some((record, outcome)) = engine
            .swap(id)
            .and_then(|record| Some((record, record.outcome()?)))
        else {
            return String::new();
        };
        let (role, deal) = (record.role(), record.deal());
        let (omb, asset) = (
            show_omb(deal.omb_amount),
            self.amount(&deal.asset, deal.asset_amount),
        );
        let account = self.account_name(&account_of(role, deal));
        let place = match record.recipient() {
            None => format!("in {account}"),
            Some(to) => format!(
                "at {}, unless an earlier try has brought them to {account}",
                show_address(&to)
            ),
        };
        match (outcome, role) {
            (Outcome::Swapped, Role::Buyer) => format!("done. {omb} are in your wallet"),
            (Outcome::Swapped, Role::Seller) => format!("done. {asset} are {place}"),
            (Outcome::Returned, Role::Buyer) => format!("over without a swap. {asset} are back {place}"),
            (Outcome::Returned, Role::Seller) => {
                format!("over without a swap. {omb} are back in your wallet")
            }
            (Outcome::NothingPaid, _) => "over without a swap. You have paid nothing".into(),
            (Outcome::Lost, _) => format!("lost. The seller has taken {asset}, and the OMB have never come"),
            (Outcome::Unpaid, _) => {
                let escrow = record
                    .escrow()
                    .map(|escrow| show_address(&escrow))
                    .unwrap_or_default();
                format!(
                    "given up. {asset} have not come out of the escrow {escrow}. Type resume {} to go on",
                    id.0
                )
            }
        }
    }

    /// What this side has signed and sent. Everything of this can be found on the chains.
    pub(super) fn facts(&self, id: SwapId) -> Vec<String> {
        let (record, errand) = (self.parts.engine.swap(id), self.parts.engine.errand(id));
        let signed = record
            .map(Record::transactions)
            .or(errand.map(ErrandRecord::transactions));
        let signed = signed.unwrap_or_default().iter();
        let mut facts: Vec<_> = signed
            .map(|signed| format!("{}: {}", explain(signed.call), hex(&signed.hash)))
            .collect();
        if let Some(payment) = record.and_then(Record::omb_payment) {
            facts.push(format!("the OMB payment: {}", &hex(&payment)[2..]));
        }
        facts
    }

    /// Until when the program must run again if it stops, as long as something of this side can be at stake.
    pub(super) fn at_stake(&self, id: SwapId) -> Option<String> {
        let record = self
            .parts
            .engine
            .swap(id)
            .filter(|record| record.outcome().is_none())?;
        let deadlines = self.parts.engine.deadlines(id)?;
        let (when, why) = match record.role() {
            Role::Buyer => (deadlines.buyer_safe, "you could lose your payment"),
            Role::Seller => (deadlines.seller_safe, "you could miss the payment"),
        };
        Some(format!(
            "This program must run until the swap is over. If it stops, start it again before {}. Otherwise {why}",
            show_time(when)
        ))
    }

    /// The accounts of the settings, and all others that the user has ever used.
    fn known_accounts(&self) -> Vec<EvmAddress> {
        let engine = &self.parts.engine;
        let used = engine.all().into_iter().filter_map(|id| match engine.swap(id) {
            Some(record) => Some(account_of(record.role(), record.deal())),
            None => engine.errand(id).map(|errand| errand.errand().account),
        });
        let used: Vec<EvmAddress> = used.collect();
        let accounts = self.parts.accounts.iter().enumerate();
        let known = accounts
            .filter(|(place, account)| *place < self.parts.settings.limits.swaps || used.contains(account));
        known.map(|(_, account)| *account).collect()
    }

    fn account(&self, number: u32) -> EvmAddress {
        let place = (number as usize).saturating_sub(1);
        self.parts.accounts.get(place).copied().unwrap_or_default()
    }

    /// The number of an account, or 0 if it is none of the user's.
    fn number_of(&self, account: &EvmAddress) -> u32 {
        let numbers = (1..).zip(&self.parts.accounts);
        let mut numbers = numbers.filter(|(_, one)| *one == account);
        numbers.next().map_or(0, |(number, _)| number)
    }

    fn account_name(&self, account: &EvmAddress) -> String {
        format!("account {} ({})", self.number_of(account), show_address(account))
    }

    pub(super) fn name(&self, id: SwapId) -> String {
        let kind = if self.parts.engine.errand(id).is_some() {
            "errand"
        } else {
            "swap"
        };
        format!("{kind} {}", id.0)
    }

    fn amount(&self, asset: &EvmAddress, amount: u128) -> String {
        match self.parts.profile.asset(asset) {
            Some(asset) => format!("{} {}", show_amount(amount, asset.decimals), asset.name),
            None => format!("{amount} of {}", show_address(asset)),
        }
    }

    /// What one side does in a swap.
    pub(super) fn describe(&self, role: Role, trade: &Trade) -> String {
        let (omb, asset) = (
            show_omb(trade.omb_amount),
            self.amount(&trade.asset, trade.asset_amount),
        );
        let what = if role == Role::Buyer { "buy" } else { "sell" };
        format!("{what} {omb} for {asset}")
    }

    fn describe_errand(&self, errand: &Errand) -> String {
        let place = if errand.on_ethereum { " on Ethereum" } else { "" };
        let account = self.account_name(&errand.account);
        match &errand.task {
            Task::SendEth { to, amount } => {
                let amount = amount.map_or("all ETH".into(), |amount| self.amount(&ETH, amount));
                format!("send {amount} from {account}{place} to {}", show_address(to))
            }
            Task::SendToken { token, to, amount } => {
                format!(
                    "send {} from {account} to {}",
                    self.amount(token, *amount),
                    show_address(to)
                )
            }
            Task::Create { .. } => format!("put a contract on {} with {account}", self.parts.profile.name),
            Task::Mint { token, amount } => format!("make {} for {account}", self.amount(token, *amount)),
        }
    }

    /// What the user does in a swap or errand.
    pub(super) fn what(&self, id: SwapId) -> String {
        if let Some(record) = self.parts.engine.swap(id) {
            let deal = record.deal();
            let trade = Trade {
                omb_amount: deal.omb_amount,
                asset: deal.asset,
                asset_amount: deal.asset_amount,
                confirmations: deal.omb_confirmations,
            };
            return self.describe(record.role(), &trade);
        }
        let errand = self.parts.engine.errand(id);
        errand
            .map(|errand| self.describe_errand(errand.errand()))
            .unwrap_or_default()
    }
}

/// The account of one side.
fn account_of(role: Role, deal: &swap_keys::Deal) -> EvmAddress {
    match role {
        Role::Buyer => deal.buyer,
        Role::Seller => deal.seller,
    }
}

/// What a transaction does.
fn explain(call: Call) -> &'static str {
    match call {
        Call::Approve(_) => "a transaction lets the factory take the payment",
        Call::Open => "a transaction pays into the escrow",
        Call::Ready => "a transaction confirms that the OMB have arrived",
        Call::Claim => "a transaction takes the payment",
        Call::Refund => "a transaction takes the payment back",
        Call::Payout | Call::PayoutTo(_) => "a transaction repeats the payment out of the escrow",
        Call::Deposit(_) => "a transaction on Ethereum carries another one to the chain",
        Call::Force(_) => "a transaction on Ethereum forces the chain to take another one",
        Call::Errand => "the transaction",
    }
}

fn hex(bytes: &Word) -> String {
    let digits: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("0x{digits}")
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digits = text.trim().strip_prefix("0x")?.as_bytes();
    let byte = |pair: &[u8]| u8::from_str_radix(str::from_utf8(pair).ok()?, 16).ok();
    digits.chunks(2).map(byte).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The addresses in the profiles follow from the code that the program puts on the chain.
    #[test]
    fn the_contracts_come_to_the_addresses_in_the_profiles() {
        for profile in [ChainProfile::ARBITRUM_SEPOLIA, ChainProfile::PRIVATE] {
            let token = profile.assets.iter().find(|asset| asset.for_tests).unwrap();
            for (code, address) in [(FACTORY, profile.factory), (TEST_USDT, Some(token.address))] {
                let code = from_hex(code).unwrap();
                assert_eq!(Some(swap_keys::deployed(&CREATE2_PROXY, &code)), address);
            }
        }
        assert_eq!(from_hex("0x0aff\n"), Some(vec![10, 255]));
        assert_eq!((from_hex("0aff"), from_hex("0x0g")), (None, None));
    }
}
