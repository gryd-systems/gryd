use anchor_lang::prelude::*;

pub mod errors;
pub mod state;

use errors::BenchError;
use state::*;

declare_id!("Y52J7kJcqph4PxWyru5W4eqb9pJw8FdMHxsWVM3xhLW");

// Program symbols and on-chain account names use the VERDX concept vocabulary
// (Bench, Docket, Panel, Opinion, Ruling, Seal, Appeal, Juror, Bond) -- never
// abstract words like Registry / Manager / Config.
//
// VERDX judges disputes; it does not custody the disputed asset. Deposits here
// are filing bonds and juror-reward funding, not the asset under dispute --
// that stays with the integrating escrow protocol.
//
// Nothing in this program claims a ruling is correct. Rulings are produced by
// models with no human review layer, and they are the output of an agreed
// arbitration tool, not a court decision and not legal advice.

// ---------------------------------------------------------------------------
// Program
// ---------------------------------------------------------------------------

#[program]
pub mod verdx_bench {
    use super::*;

    /// Create the singleton bench: authority, treasury, economic parameters,
    /// and the monotonic case-number counter. The bench is the only minter of
    /// case numbers, so the docket sequence is gap-free and collision-free.
    pub fn initialize_bench(
        ctx: Context<InitializeBench>,
        treasury: Pubkey,
        min_deposit_lamports: u64,
        default_panel_size: u8,
        juror_bond_lamports: u64,
        juror_reward_bps: u16,
    ) -> Result<()> {
        require!(
            (MIN_PANEL_SIZE..=MAX_PANEL_SIZE).contains(&default_panel_size),
            BenchError::PanelSizeOutOfRange
        );
        require_gte!(
            BPS_DENOMINATOR,
            u64::from(juror_reward_bps),
            BenchError::BpsOutOfRange
        );

        let bench = &mut ctx.accounts.bench;
        bench.authority = ctx.accounts.authority.key();
        bench.treasury = treasury;
        bench.docket_counter = 0;
        bench.total_sealed = 0;
        bench.total_opinions = 0;
        bench.total_dissenting_opinions = 0;
        bench.total_dissenting_cases = 0;
        bench.total_appeals_heard = 0;
        bench.total_appeals_reversed = 0;
        bench.current_revision = 0;
        bench.default_panel_size = default_panel_size;
        bench.min_deposit_lamports = min_deposit_lamports;
        bench.juror_bond_lamports = juror_bond_lamports;
        bench.juror_reward_bps = juror_reward_bps;
        bench.bump = ctx.bumps.bench;
        Ok(())
    }

    /// Seat a model on the bench.
    pub fn enroll_juror(
        ctx: Context<EnrollJuror>,
        model_id_hash: [u8; 32],
        lens_hash: [u8; 32],
    ) -> Result<()> {
        let juror = &mut ctx.accounts.juror_record;
        juror.juror = ctx.accounts.juror.key();
        juror.model_id_hash = model_id_hash;
        juror.lens_hash = lens_hash;
        juror.active = true;
        juror.commits = 0;
        juror.reveals = 0;
        juror.strikes = 0;
        juror.dissents = 0;
        juror.slashed_lamports = 0;
        juror.bump = ctx.bumps.juror_record;
        Ok(())
    }

    /// Take a model off the active roster, or put it back.
    ///
    /// The record itself is never deleted: its strike and dissent history is
    /// part of the bench's published statistics and outlives its seat.
    pub fn set_juror_active(ctx: Context<SetJurorActive>, active: bool) -> Result<()> {
        ctx.accounts.juror_record.active = active;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Contexts
// ---------------------------------------------------------------------------

// Account order inside every context is load-bearing: a constraint may only
// name an account declared before it, so signers and plain keys come first and
// derived PDAs follow in dependency order.

#[derive(Accounts)]
pub struct InitializeBench<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(
        init,
        payer = authority,
        space = 8 + Bench::INIT_SPACE,
        seeds = [b"bench"],
        bump
    )]
    pub bench: Account<'info, Bench>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct EnrollJuror<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    /// CHECK: identity only. The bench seats this key; it does not sign here.
    pub juror: UncheckedAccount<'info>,
    #[account(seeds = [b"bench"], bump = bench.bump, has_one = authority)]
    pub bench: Account<'info, Bench>,
    #[account(
        init,
        payer = authority,
        space = 8 + Juror::INIT_SPACE,
        seeds = [b"juror", juror.key().as_ref()],
        bump
    )]
    pub juror_record: Account<'info, Juror>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct SetJurorActive<'info> {
    pub authority: Signer<'info>,
    #[account(seeds = [b"bench"], bump = bench.bump, has_one = authority)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"juror", juror_record.juror.as_ref()],
        bump = juror_record.bump
    )]
    pub juror_record: Account<'info, Juror>,
}
