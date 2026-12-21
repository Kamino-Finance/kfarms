use std::ops::Deref;

use anchor_lang::prelude::*;
use anchor_spl::{
    associated_token::get_associated_token_address_with_program_id,
    token_interface::{
        Mint as MintInterface, TokenAccount as TokenAccountInterface, TokenInterface,
    },
};

use crate::{
    farm_operations, gen_signer_seeds_two,
    state::TimeUnit,
    token_operations,
    types::HarvestEffects,
    utils::{
        constraints::{check_remaining_accounts, token_2022::validate_reward_token_extensions},
        consts::*,
        scope::load_scope_price,
    },
    FarmError, FarmState, GlobalConfig, UserState,
};

pub fn process(ctx: Context<HarvestReward>, reward_index: u64) -> Result<()> {
    check_remaining_accounts(&ctx)?;
    validate_reward_token_extensions(&ctx.accounts.reward_mint.to_account_info())?;

    let farm_state = &mut ctx.accounts.farm_state.load_mut()?;
    let time_unit = farm_state.time_unit;
    let scope_price = load_scope_price(&ctx.accounts.scope_prices, farm_state)?;

    let user_state = &mut ctx.accounts.user_state.load_mut()?;
    let global_config = &ctx.accounts.global_config.load()?;

    require!(
        reward_index < farm_state.num_reward_tokens,
        FarmError::RewardIndexOutOfRange
    );

    msg!(
        "HarvestReward user_state {:?}, farm_state {:?} ts {}",
        ctx.accounts.user_state.key(),
        ctx.accounts.farm_state.key(),
        TimeUnit::now_from_clock(time_unit, &Clock::get()?)
    );
    let HarvestEffects {
        reward_user,
        reward_treasury,
    } = farm_operations::harvest(
        farm_state,
        user_state,
        global_config,
        scope_price,
        reward_index as usize,
        TimeUnit::now_from_clock(time_unit, &Clock::get()?),
    )?;

    msg!(
        "owner {:?} amount_user {:?}, amount_treasury {:?}",
        user_state.owner,
        reward_user,
        reward_treasury
    );

    let farm_state_key = ctx.accounts.farm_state.key();

    let signer_seeds: &[&[&[u8]]] = gen_signer_seeds_two!(
        BASE_SEED_FARM_VAULTS_AUTHORITY,
        farm_state_key,
        farm_state.farm_vaults_authority_bump as u8
    );

    if reward_user > 0 {
        token_operations::transfer_2022_from_vault(
            reward_user,
            signer_seeds,
            &ctx.accounts.user_reward_token_account.to_account_info(),
            &ctx.accounts.rewards_vault.to_account_info(),
            &ctx.accounts.farm_vaults_authority,
            &ctx.accounts.token_program,
            &ctx.accounts.reward_mint.to_account_info(),
        )?;
    }

    if reward_treasury > 0 {
        token_operations::transfer_2022_from_vault(
            reward_treasury,
            signer_seeds,
            &ctx.accounts.rewards_treasury_vault.to_account_info(),
            &ctx.accounts.rewards_vault.to_account_info(),
            &ctx.accounts.farm_vaults_authority,
            &ctx.accounts.token_program,
            &ctx.accounts.reward_mint.to_account_info(),
        )?;
    }

    Ok(())
}

#[derive(Accounts)]
#[instruction(reward_index: u64)]
pub struct HarvestReward<'info> {
    #[account(mut,
        constraint = check_owner_harvesting_permissionless(payer.key(), farm_state.load()?.deref(), user_state.load()?.deref()) @ FarmError::HarvestingNotPermissionlessPayerMismatch,
    )]
    pub payer: Signer<'info>,

    #[account(mut,
        has_one = farm_state,
    )]
    pub user_state: AccountLoader<'info, UserState>,

    #[account(
        mut,
        has_one = global_config,
        has_one = farm_vaults_authority
    )]
    pub farm_state: AccountLoader<'info, FarmState>,

    pub global_config: AccountLoader<'info, GlobalConfig>,

    pub reward_mint: Box<InterfaceAccount<'info, MintInterface>>,

    #[account(mut,
        token::authority = user_state.load()?.owner,
        token::mint = reward_mint.key(),
        token::token_program = token_program,
        constraint = check_user_reward_token_account(
            payer.key(),
            &user_state.load()?.owner,
            reward_mint.key(),
            token_program.key(),
            user_reward_token_account.key(),
        ) @ FarmError::UserRewardTokenAccountMustBeAta
    )]
    pub user_reward_token_account: Box<InterfaceAccount<'info, TokenAccountInterface>>,

    #[account(mut,
        seeds = [BASE_SEED_REWARD_VAULT, farm_state.key().as_ref(), rewards_vault.mint.as_ref()],
        bump,
        constraint = rewards_vault.delegate.is_none() @ FarmError::RewardsVaultHasDelegate,
        constraint = rewards_vault.close_authority.is_none() @ FarmError::RewardsVaultHasCloseAuthority,
        constraint = rewards_vault.key() == farm_state.load()?.reward_infos[reward_index as usize].rewards_vault @ FarmError::RewardVaultMismatch,
        token::mint = reward_mint,
        token::token_program = token_program
    )]
    pub rewards_vault: Box<InterfaceAccount<'info, TokenAccountInterface>>,

    #[account(mut,
        seeds = [BASE_SEED_REWARD_TREASURY_VAULT.as_ref(), global_config.key().as_ref(), rewards_vault.mint.as_ref()],
        bump,
        constraint = rewards_vault.delegate.is_none() @ FarmError::RewardsTreasuryVaultHasDelegate,
        constraint = rewards_vault.close_authority.is_none() @ FarmError::RewardsTreasuryVaultHasCloseAuthority,
        token::mint = reward_mint,
        token::token_program = token_program
    )]
    pub rewards_treasury_vault: Box<InterfaceAccount<'info, TokenAccountInterface>>,

    /// CHECK: Verified with a has_one constraint in farm state
    #[account(
        seeds = [BASE_SEED_FARM_VAULTS_AUTHORITY, farm_state.key().as_ref()],
        bump,
    )]
    pub farm_vaults_authority: UncheckedAccount<'info>,

    /// CHECK: Farm checks this
    pub scope_prices: Option<AccountLoader<'info, scope::OraclePrices>>,

    pub token_program: Interface<'info, TokenInterface>,
}

pub fn check_owner_harvesting_permissionless(
    payer: Pubkey,
    farm_state: &FarmState,
    user_state: &UserState,
) -> bool {
    if farm_state.is_harvesting_permissionless == 0 {
        user_state.owner == payer
    } else {
        true
    }
}

pub fn check_user_reward_token_account(
    payer: Pubkey,
    owner: &Pubkey,
    mint: Pubkey,
    token_program: Pubkey,
    user_reward_token_account: Pubkey,
) -> bool {
    if payer == *owner {
        true
    } else {
        let expected_ata =
            get_associated_token_address_with_program_id(owner, &mint, &token_program);
        user_reward_token_account == expected_ata
    }
}
