extern crate std;

use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    Address, Env, Error,
};

use crate::{EscrowContract, EscrowContractClient, EscrowError, EscrowState};

fn escrow_error(error: EscrowError) -> Error {
    Error::from_contract_error(error as u32)
}

struct TestContext<'a> {
    env: Env,
    client: EscrowContractClient<'a>,
    depositor: Address,
    beneficiary: Address,
    arbiter: Address,
    token_id: Address,
    token: TokenClient<'a>,
}

fn setup<'a>(env: &'a Env) -> TestContext<'a> {
    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);

    let contract_id = env.register(EscrowContract, ());
    let client = EscrowContractClient::new(env, &contract_id);

    let depositor = Address::generate(env);
    let beneficiary = Address::generate(env);
    let arbiter = Address::generate(env);

    let token_admin = Address::generate(env);
    let sac = env.register_stellar_asset_contract_v2(token_admin);
    let token_id = sac.address();
    let token = TokenClient::new(env, &token_id);
    StellarAssetClient::new(env, &token_id).mint(&depositor, &1_000_000);

    TestContext {
        env: env.clone(),
        client,
        depositor,
        beneficiary,
        arbiter,
        token_id,
        token,
    }
}

#[test]
fn create_and_release_by_depositor_transfers_tokens() {
    let env = Env::default();
    let ctx = setup(&env);

    ctx.client.create_escrow(
        &1,
        &ctx.depositor,
        &ctx.beneficiary,
        &ctx.arbiter,
        &ctx.token_id,
        &250_000,
        &2_000,
    );

    assert_eq!(ctx.token.balance(&ctx.depositor), 750_000);
    assert_eq!(ctx.token.balance(&ctx.client.address), 250_000);
    assert_eq!(ctx.client.get_escrow(&1).state, EscrowState::Funded);

    ctx.client.release(&1, &ctx.depositor);
    assert_eq!(ctx.client.get_escrow(&1).state, EscrowState::Released);
    assert_eq!(ctx.token.balance(&ctx.beneficiary), 250_000);
    assert_eq!(ctx.token.balance(&ctx.client.address), 0);
}

#[test]
fn expire_refund_requires_deadline_then_returns_funds() {
    let env = Env::default();
    let ctx = setup(&env);

    ctx.client.create_escrow(
        &2,
        &ctx.depositor,
        &ctx.beneficiary,
        &ctx.arbiter,
        &ctx.token_id,
        &300_000,
        &5_000,
    );

    assert_eq!(
        ctx.client.try_expire_refund(&2),
        Err(Ok(escrow_error(EscrowError::DeadlineNotReached)))
    );

    ctx.env.ledger().set_timestamp(5_000);
    ctx.client.expire_refund(&2);
    assert_eq!(ctx.client.get_escrow(&2).state, EscrowState::Refunded);
    assert_eq!(ctx.token.balance(&ctx.depositor), 1_000_000);
    assert_eq!(ctx.token.balance(&ctx.client.address), 0);
}

#[test]
fn dispute_and_arbiter_resolution_to_beneficiary_or_depositor() {
    let env = Env::default();
    let ctx = setup(&env);

    ctx.client.create_escrow(
        &3,
        &ctx.depositor,
        &ctx.beneficiary,
        &ctx.arbiter,
        &ctx.token_id,
        &100_000,
        &5_000,
    );
    ctx.client.dispute(&3, &ctx.beneficiary);
    assert_eq!(ctx.client.get_escrow(&3).state, EscrowState::Disputed);

    ctx.client.resolve_dispute(&3, &true);
    assert_eq!(ctx.client.get_escrow(&3).state, EscrowState::Released);
    assert_eq!(ctx.token.balance(&ctx.beneficiary), 100_000);

    ctx.client.create_escrow(
        &4,
        &ctx.depositor,
        &ctx.beneficiary,
        &ctx.arbiter,
        &ctx.token_id,
        &200_000,
        &5_000,
    );
    ctx.client.dispute(&4, &ctx.depositor);
    ctx.client.resolve_dispute(&4, &false);
    assert_eq!(ctx.client.get_escrow(&4).state, EscrowState::Refunded);
    assert_eq!(ctx.token.balance(&ctx.depositor), 900_000);
}

#[test]
fn beneficiary_can_voluntarily_refund_and_unauthorized_release_fails() {
    let env = Env::default();
    let ctx = setup(&env);

    ctx.client.create_escrow(
        &5,
        &ctx.depositor,
        &ctx.beneficiary,
        &ctx.arbiter,
        &ctx.token_id,
        &150_000,
        &5_000,
    );

    let outsider = Address::generate(&env);
    assert_eq!(
        ctx.client.try_release(&5, &outsider),
        Err(Ok(escrow_error(EscrowError::Unauthorized)))
    );

    ctx.client.refund_by_beneficiary(&5);
    assert_eq!(ctx.client.get_escrow(&5).state, EscrowState::Refunded);
    assert_eq!(ctx.token.balance(&ctx.depositor), 1_000_000);
}

#[test]
fn duplicate_id_and_invalid_amount_are_rejected() {
    let env = Env::default();
    let ctx = setup(&env);

    assert_eq!(
        ctx.client.try_create_escrow(
            &6,
            &ctx.depositor,
            &ctx.beneficiary,
            &ctx.arbiter,
            &ctx.token_id,
            &0,
            &5_000,
        ),
        Err(Ok(escrow_error(EscrowError::InvalidAmount)))
    );

    ctx.client.create_escrow(
        &6,
        &ctx.depositor,
        &ctx.beneficiary,
        &ctx.arbiter,
        &ctx.token_id,
        &50_000,
        &5_000,
    );
    assert_eq!(
        ctx.client.try_create_escrow(
            &6,
            &ctx.depositor,
            &ctx.beneficiary,
            &ctx.arbiter,
            &ctx.token_id,
            &50_000,
            &5_000,
        ),
        Err(Ok(escrow_error(EscrowError::AlreadyExists)))
    );
}
