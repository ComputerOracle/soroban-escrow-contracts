//! # Stellar Escrow
//!
//! Conditional multi-party escrow standard package for Soroban smart contracts
//! on Stellar (`SEP-41` / Stellar Asset Contract tokens).
//!
//! Supports depositor funding with an absolute ledger deadline, authorized
//! release by the depositor or designated arbiter, voluntary refund by the
//! beneficiary, post-deadline reclamation by the depositor, and dispute
//! escalation resolved exclusively by the arbiter.

#![no_std]

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error,
    token::TokenClient, Address, Env,
};

#[cfg(test)]
mod test;

/// Persistent storage lifetime threshold (~30 days at 5s ledger close).
pub const ESCROW_TTL_THRESHOLD: u32 = 518_400;
/// Persistent storage extension target (~60 days at 5s ledger close).
pub const ESCROW_TTL_EXTEND: u32 = 1_036_800;

/// Lifecycle state of an escrow deal.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscrowState {
    Funded,
    Released,
    Refunded,
    Disputed,
}

/// On-chain record for a single conditional escrow deal.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowDeal {
    pub id: u64,
    pub depositor: Address,
    pub beneficiary: Address,
    pub arbiter: Address,
    pub token: Address,
    pub amount: i128,
    pub deadline: u64,
    pub state: EscrowState,
}

/// Typed errors emitted by [`EscrowContract`].
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum EscrowError {
    AlreadyExists = 1,
    NotFound = 2,
    InvalidAmount = 3,
    InvalidState = 4,
    Unauthorized = 5,
    DeadlineNotReached = 6,
    DeadlineExpired = 7,
    InvalidParty = 8,
}

#[contracttype]
#[derive(Clone)]
pub enum EscrowStorageKey {
    Deal(u64),
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowCreated {
    #[topic]
    pub id: u64,
    pub depositor: Address,
    pub beneficiary: Address,
    pub arbiter: Address,
    pub token: Address,
    pub amount: i128,
    pub deadline: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowReleased {
    #[topic]
    pub id: u64,
    pub beneficiary: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowRefunded {
    #[topic]
    pub id: u64,
    pub depositor: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowDisputed {
    #[topic]
    pub id: u64,
    pub caller: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowResolved {
    #[topic]
    pub id: u64,
    pub recipient: Address,
    pub amount: i128,
    pub released_to_beneficiary: bool,
}

fn read_deal(e: &Env, id: u64) -> EscrowDeal {
    let key = EscrowStorageKey::Deal(id);
    let deal: EscrowDeal = e
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| panic_with_error!(e, EscrowError::NotFound));
    e.storage()
        .persistent()
        .extend_ttl(&key, ESCROW_TTL_THRESHOLD, ESCROW_TTL_EXTEND);
    deal
}

fn write_deal(e: &Env, deal: &EscrowDeal) {
    let key = EscrowStorageKey::Deal(deal.id);
    e.storage().persistent().set(&key, deal);
    e.storage()
        .persistent()
        .extend_ttl(&key, ESCROW_TTL_THRESHOLD, ESCROW_TTL_EXTEND);
}

#[contract]
pub struct EscrowContract;

#[contractimpl]
impl EscrowContract {
    /// Creates and funds a new escrow deal, transferring `amount` of `token` from `depositor`.
    #[allow(clippy::too_many_arguments)]
    pub fn create_escrow(
        e: Env,
        id: u64,
        depositor: Address,
        beneficiary: Address,
        arbiter: Address,
        token: Address,
        amount: i128,
        deadline: u64,
    ) {
        depositor.require_auth();

        let key = EscrowStorageKey::Deal(id);
        if e.storage().persistent().has(&key) {
            panic_with_error!(&e, EscrowError::AlreadyExists);
        }
        if amount <= 0 {
            panic_with_error!(&e, EscrowError::InvalidAmount);
        }
        if depositor == beneficiary {
            panic_with_error!(&e, EscrowError::InvalidParty);
        }
        if deadline <= e.ledger().timestamp() {
            panic_with_error!(&e, EscrowError::DeadlineExpired);
        }

        let deal = EscrowDeal {
            id,
            depositor: depositor.clone(),
            beneficiary: beneficiary.clone(),
            arbiter: arbiter.clone(),
            token: token.clone(),
            amount,
            deadline,
            state: EscrowState::Funded,
        };
        write_deal(&e, &deal);

        TokenClient::new(&e, &token).transfer(&depositor, &e.current_contract_address(), &amount);

        EscrowCreated {
            id,
            depositor,
            beneficiary,
            arbiter,
            token,
            amount,
            deadline,
        }
        .publish(&e);
    }

    /// Releases escrowed tokens to `beneficiary`. Callable by `depositor` or `arbiter`.
    pub fn release(e: Env, id: u64, caller: Address) {
        caller.require_auth();
        let mut deal = read_deal(&e, id);
        if deal.state != EscrowState::Funded {
            panic_with_error!(&e, EscrowError::InvalidState);
        }
        if caller != deal.depositor && caller != deal.arbiter {
            panic_with_error!(&e, EscrowError::Unauthorized);
        }

        deal.state = EscrowState::Released;
        write_deal(&e, &deal);

        TokenClient::new(&e, &deal.token).transfer(
            &e.current_contract_address(),
            &deal.beneficiary,
            &deal.amount,
        );

        EscrowReleased {
            id,
            beneficiary: deal.beneficiary,
            amount: deal.amount,
        }
        .publish(&e);
    }

    /// Allows `beneficiary` to voluntarily cancel and refund escrowed tokens to `depositor`.
    pub fn refund_by_beneficiary(e: Env, id: u64) {
        let mut deal = read_deal(&e, id);
        deal.beneficiary.require_auth();
        if deal.state != EscrowState::Funded {
            panic_with_error!(&e, EscrowError::InvalidState);
        }

        deal.state = EscrowState::Refunded;
        write_deal(&e, &deal);

        TokenClient::new(&e, &deal.token).transfer(
            &e.current_contract_address(),
            &deal.depositor,
            &deal.amount,
        );

        EscrowRefunded {
            id,
            depositor: deal.depositor,
            amount: deal.amount,
        }
        .publish(&e);
    }

    /// Reclaims escrowed tokens back to `depositor` once `deadline` has been reached.
    pub fn expire_refund(e: Env, id: u64) {
        let mut deal = read_deal(&e, id);
        deal.depositor.require_auth();
        if deal.state != EscrowState::Funded {
            panic_with_error!(&e, EscrowError::InvalidState);
        }
        if e.ledger().timestamp() < deal.deadline {
            panic_with_error!(&e, EscrowError::DeadlineNotReached);
        }

        deal.state = EscrowState::Refunded;
        write_deal(&e, &deal);

        TokenClient::new(&e, &deal.token).transfer(
            &e.current_contract_address(),
            &deal.depositor,
            &deal.amount,
        );

        EscrowRefunded {
            id,
            depositor: deal.depositor,
            amount: deal.amount,
        }
        .publish(&e);
    }

    /// Escalates a funded deal to `Disputed` state. Callable by `depositor` or `beneficiary`.
    pub fn dispute(e: Env, id: u64, caller: Address) {
        caller.require_auth();
        let mut deal = read_deal(&e, id);
        if deal.state != EscrowState::Funded {
            panic_with_error!(&e, EscrowError::InvalidState);
        }
        if caller != deal.depositor && caller != deal.beneficiary {
            panic_with_error!(&e, EscrowError::Unauthorized);
        }

        deal.state = EscrowState::Disputed;
        write_deal(&e, &deal);

        EscrowDisputed { id, caller }.publish(&e);
    }

    /// Resolves a disputed deal exclusively by `arbiter`, settling funds either to `beneficiary`
    /// or back to `depositor`.
    pub fn resolve_dispute(e: Env, id: u64, release_to_beneficiary: bool) {
        let mut deal = read_deal(&e, id);
        deal.arbiter.require_auth();
        if deal.state != EscrowState::Disputed {
            panic_with_error!(&e, EscrowError::InvalidState);
        }

        let recipient = if release_to_beneficiary {
            deal.state = EscrowState::Released;
            deal.beneficiary.clone()
        } else {
            deal.state = EscrowState::Refunded;
            deal.depositor.clone()
        };
        write_deal(&e, &deal);

        TokenClient::new(&e, &deal.token).transfer(
            &e.current_contract_address(),
            &recipient,
            &deal.amount,
        );

        EscrowResolved {
            id,
            recipient,
            amount: deal.amount,
            released_to_beneficiary: release_to_beneficiary,
        }
        .publish(&e);
    }

    /// Retrieves an escrow deal by `id`.
    pub fn get_escrow(e: Env, id: u64) -> EscrowDeal {
        read_deal(&e, id)
    }
}
