use anchor_lang::prelude::*;
use anchor_lang::solana_program::hash::hashv;

pub mod errors;
pub mod events;
pub mod state;

use errors::BenchError;
use events::*;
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
// Hashing
// ---------------------------------------------------------------------------

/// Wire form of a verdict, as it appears inside a commitment preimage.
///
/// Four bytes: label tag, claimant share little-endian, reason tag. The reason
/// is part of the committed value so a juror cannot reveal the same label with
/// a reason chosen after seeing which way the panel went.
fn verdict_preimage(outcome: &Outcome, reason: Option<UnadjudicableReason>) -> [u8; 4] {
    let bps = outcome.claimant_bps.to_le_bytes();
    [
        outcome.kind.tag(),
        bps[0],
        bps[1],
        reason.map_or(0, |r| r.tag()),
    ]
}

/// The commitment a juror publishes before revealing anything.
///
/// Binds verdict, rationale, model fingerprint, salt and juror identity, then
/// pins the whole thing to one docket and one round. Without that pin, a
/// commitment published for round 0 could be replayed verbatim into an appeal
/// round, which would let a juror pre-commit to a position before the appeal
/// panel even existed.
pub fn opinion_commitment(
    docket_id: u64,
    round: u8,
    juror: &Pubkey,
    outcome: &Outcome,
    reason: Option<UnadjudicableReason>,
    rationale_hash: &[u8; 32],
    model_fingerprint: &[u8; 32],
    salt: &[u8; 32],
) -> [u8; 32] {
    hashv(&[
        OPINION_DOMAIN,
        &verdict_preimage(outcome, reason),
        rationale_hash,
        model_fingerprint,
        salt,
        juror.as_ref(),
        &docket_id.to_le_bytes(),
        &[round],
    ])
    .to_bytes()
}

/// The operator's own pre-commitment to how this panel is composed.
///
/// Published when the round opens, before any model is called, and the
/// preimage is checked at seal time. This is commit-reveal turned on the
/// operator rather than on the jurors: running a panel, reading the result and
/// then picking a favourable roster does not merely violate a policy, it fails
/// this hash check.
pub fn composition_commitment(
    docket_id: u64,
    round: u8,
    roster_hash: &[u8; 32],
    prompt_template_hash: &[u8; 32],
    salt: &[u8; 32],
) -> [u8; 32] {
    hashv(&[
        COMPOSITION_DOMAIN,
        roster_hash,
        prompt_template_hash,
        salt,
        &docket_id.to_le_bytes(),
        &[round],
    ])
    .to_bytes()
}

// ---------------------------------------------------------------------------
// Lamport movement
// ---------------------------------------------------------------------------

/// Move lamports out of a program-owned PDA.
///
/// A PDA cannot sign a system transfer of its own funds, so the balances are
/// edited directly. The rent-exempt minimum is held back on every path: an
/// account drained below it is scheduled for deletion by the runtime, and for
/// a `JurorOpinion` that would erase a minority opinion the archive is
/// supposed to keep forever.
fn debit_pda(from: &AccountInfo, to: &AccountInfo, amount: u64) -> Result<()> {
    if amount == 0 {
        return Ok(());
    }
    let reserve = Rent::get()?.minimum_balance(from.data_len());
    let remaining = from
        .lamports()
        .checked_sub(amount)
        .ok_or(BenchError::InsufficientEscrow)?;
    require_gte!(remaining, reserve, BenchError::RentReserveViolation);

    // Both balances are read before either borrow is taken. Reading `to` while
    // its own mutable borrow is live would panic on the RefCell.
    let credited = to
        .lamports()
        .checked_add(amount)
        .ok_or(BenchError::MathOverflow)?;
    **from.try_borrow_mut_lamports()? = remaining;
    **to.try_borrow_mut_lamports()? = credited;
    Ok(())
}

/// Lamports held by a PDA above its rent-exempt floor.
fn free_balance(info: &AccountInfo) -> Result<u64> {
    let reserve = Rent::get()?.minimum_balance(info.data_len());
    Ok(info.lamports().saturating_sub(reserve))
}

// ---------------------------------------------------------------------------
// Deciding a round
// ---------------------------------------------------------------------------

struct Decision {
    outcome: Outcome,
    reason: Option<UnadjudicableReason>,
    no_majority: bool,
    dissent_count: u8,
    consensus_bps: u16,
}

/// Turn a round's tally into an outcome.
///
/// A decision requires a strict majority of the revealed opinions and a single
/// largest bucket. A tie, or a plurality that falls short of a majority, is
/// reported as `Unadjudicable` rather than resolved by any tie-break: picking
/// the lower docket id, the earliest reveal, or the claimant's side would all
/// invent a winner the panel never produced. "The panel did not converge" is a
/// real result and this program is willing to publish it.
fn decide(panel: &Panel) -> Result<Decision> {
    let revealed = panel.revealed;
    require_gt!(revealed, 0, BenchError::NoRevealedOpinions);

    let mut top_votes: u8 = 0;
    let mut top_outcome = Outcome::unadjudicable();
    let mut tied = false;
    for entry in panel.tally.iter() {
        if entry.votes > top_votes {
            top_votes = entry.votes;
            top_outcome = entry.outcome;
            tied = false;
        } else if entry.votes == top_votes {
            tied = true;
        }
    }

    // Strict majority of those who actually spoke.
    let majority_threshold = revealed / 2 + 1;
    let converged = !tied && top_votes >= majority_threshold;

    // Floored, matching the archive's majority-share definition exactly so the
    // two never disagree by a rounding step.
    let consensus_bps = (u64::from(top_votes)
        .checked_mul(BPS_DENOMINATOR)
        .ok_or(BenchError::MathOverflow)?
        / u64::from(revealed)) as u16;

    // Everyone outside the largest bloc. When the panel did not converge there
    // is no majority to be outside of, and this is the count of jurors who did
    // not join the largest bloc -- reported as such, not as a mandate.
    let dissent_count = revealed
        .checked_sub(top_votes)
        .ok_or(BenchError::MathOverflow)?;

    if converged {
        let reason = if matches!(top_outcome.kind, VerdictKind::Unadjudicable) {
            Some(dominant_reason(&panel.reason_tally))
        } else {
            None
        };
        Ok(Decision {
            outcome: top_outcome,
            reason,
            no_majority: false,
            dissent_count,
            consensus_bps,
        })
    } else {
        Ok(Decision {
            outcome: Outcome::unadjudicable(),
            reason: Some(UnadjudicableReason::AmbiguousStandard),
            no_majority: true,
            dissent_count,
            consensus_bps,
        })
    }
}

/// Which reason a majority of unadjudicable voters gave.
///
/// A tie resolves to `AmbiguousStandard`, which is not an arbitrary pick: when
/// the panel agrees the case cannot be decided but splits on why, what it has
/// actually established is that the judging standard did not determine an
/// answer. That is the literal meaning of this reason.
fn dominant_reason(reason_tally: &[u8; 3]) -> UnadjudicableReason {
    let mut best: u8 = 0;
    let mut best_index: usize = UnadjudicableReason::AmbiguousStandard.index();
    let mut tied = false;
    for (index, votes) in reason_tally.iter().enumerate() {
        if *votes > best {
            best = *votes;
            best_index = index;
            tied = false;
        } else if *votes == best && best > 0 {
            tied = true;
        }
    }
    if best == 0 || tied {
        return UnadjudicableReason::AmbiguousStandard;
    }
    UnadjudicableReason::from_index(best_index).unwrap_or(UnadjudicableReason::AmbiguousStandard)
}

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
        filed_withdraw_grace: i64,
        force_close_grace: i64,
    ) -> Result<()> {
        require!(
            (MIN_PANEL_SIZE..=MAX_PANEL_SIZE).contains(&default_panel_size),
            BenchError::PanelSizeOutOfRange
        );
        require!(
            (MIN_GRACE..=MAX_GRACE).contains(&filed_withdraw_grace)
                && (MIN_GRACE..=MAX_GRACE).contains(&force_close_grace),
            BenchError::GraceOutOfRange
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
        bench.filed_withdraw_grace = filed_withdraw_grace;
        bench.force_close_grace = force_close_grace;
        bench.bump = ctx.bumps.bench;
        Ok(())
    }

    /// Mint the next bench revision.
    ///
    /// Roster changes are numbered like case numbers and never edited in place,
    /// because a ruling is only interpretable against the roster that produced
    /// it. The revision in force is `Bench::current_revision`; a revision's
    /// retirement is the activation of its successor.
    pub fn update_bench_revision(
        ctx: Context<UpdateBenchRevision>,
        roster_hash: [u8; 32],
        prompt_template_hash: [u8; 32],
        panel_size: u8,
        note_hash: [u8; 32],
    ) -> Result<()> {
        require!(
            (MIN_PANEL_SIZE..=MAX_PANEL_SIZE).contains(&panel_size),
            BenchError::PanelSizeOutOfRange
        );
        let now = Clock::get()?.unix_timestamp;
        let revision = ctx
            .accounts
            .bench
            .current_revision
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;

        let record = &mut ctx.accounts.revision;
        record.revision = revision;
        record.roster_hash = roster_hash;
        record.prompt_template_hash = prompt_template_hash;
        record.panel_size = panel_size;
        record.note_hash = note_hash;
        record.activated_at = now;
        record.bump = ctx.bumps.revision;

        let bench = &mut ctx.accounts.bench;
        bench.current_revision = revision;
        bench.default_panel_size = panel_size;

        emit!(BenchRevisionActivated {
            revision,
            roster_hash,
            prompt_template_hash,
            panel_size,
            activated_at: now,
        });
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

    /// File a dispute.
    ///
    /// The filer commits an evidence hash and a judging-criteria hash up front.
    /// Both are immutable once written -- no instruction in this program
    /// rewrites them -- so post-hoc evidence swapping has no code path. The
    /// filing bond is escrowed in the docket PDA.
    pub fn file_docket(
        ctx: Context<FileDocket>,
        evidence_hash: [u8; 32],
        criteria_hash: [u8; 32],
        dispute_class: String,
        claimant: Pubkey,
        respondent: Pubkey,
        deposit_lamports: u64,
    ) -> Result<()> {
        require!(
            dispute_class.len() <= MAX_DISPUTE_CLASS_LEN,
            BenchError::DisputeClassTooLong
        );
        require_gte!(
            deposit_lamports,
            ctx.accounts.bench.min_deposit_lamports,
            BenchError::DepositBelowMinimum
        );

        let docket_id = ctx.accounts.bench.docket_counter;
        let now = Clock::get()?.unix_timestamp;

        if deposit_lamports > 0 {
            anchor_lang::system_program::transfer(
                CpiContext::new(
                    ctx.accounts.system_program.to_account_info(),
                    anchor_lang::system_program::Transfer {
                        from: ctx.accounts.filer.to_account_info(),
                        to: ctx.accounts.docket.to_account_info(),
                    },
                ),
                deposit_lamports,
            )?;
        }

        let docket = &mut ctx.accounts.docket;
        docket.docket_id = docket_id;
        docket.filer = ctx.accounts.filer.key();
        docket.claimant = claimant;
        docket.respondent = respondent;
        docket.evidence_hash = evidence_hash;
        docket.criteria_hash = criteria_hash;
        docket.dispute_class = dispute_class;
        docket.deposit_lamports = deposit_lamports;
        docket.unbudgeted_lamports = deposit_lamports;
        docket.status = DocketStatus::Filed;
        docket.round = 0;
        docket.sealed_round = 0;
        docket.appeal_count = 0;
        docket.last_panel_size = 0;
        docket.filed_at = now;
        docket.sealed_at = 0;
        docket.bump = ctx.bumps.docket;

        // Mint the next case number. Checked: the counter must never wrap.
        let bench = &mut ctx.accounts.bench;
        bench.docket_counter = bench
            .docket_counter
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;

        emit!(DocketFiled {
            docket_id,
            filer: ctx.accounts.filer.key(),
            claimant,
            respondent,
            evidence_hash,
            criteria_hash,
            deposit_lamports,
            filed_at: now,
        });
        Ok(())
    }

    /// Open a hearing: publish the commit and reveal windows and the
    /// operator's pre-commitment to the panel composition.
    ///
    /// This runs before any model is called. The composition preimage is
    /// checked when the ruling is sealed.
    pub fn open_round(
        ctx: Context<OpenRound>,
        panel_size: u8,
        composition_commitment: [u8; 32],
        commit_window: i64,
        reveal_window: i64,
    ) -> Result<()> {
        let docket = &ctx.accounts.docket;
        let round = docket.round;

        match docket.status {
            DocketStatus::Filed => require_eq!(round, 0, BenchError::RoundMismatch),
            DocketStatus::Appealed => require_gt!(round, 0, BenchError::RoundMismatch),
            _ => return err!(BenchError::InvalidDocketStatus),
        }

        require!(
            (MIN_PANEL_SIZE..=MAX_PANEL_SIZE).contains(&panel_size),
            BenchError::PanelSizeOutOfRange
        );
        // An appeal that is re-heard by the same number of models is not a
        // wider look at the case, it is the same look repeated.
        if round > 0 {
            require_gt!(
                panel_size,
                docket.last_panel_size,
                BenchError::AppealPanelNotWider
            );
        }
        require!(
            (MIN_PHASE_WINDOW..=MAX_PHASE_WINDOW).contains(&commit_window)
                && (MIN_PHASE_WINDOW..=MAX_PHASE_WINDOW).contains(&reveal_window),
            BenchError::PhaseWindowOutOfRange
        );

        let now = Clock::get()?.unix_timestamp;
        let commit_deadline = now
            .checked_add(commit_window)
            .ok_or(BenchError::MathOverflow)?;
        let reveal_deadline = commit_deadline
            .checked_add(reveal_window)
            .ok_or(BenchError::MathOverflow)?;

        let docket_id = docket.docket_id;
        let bench_revision = ctx.accounts.bench.current_revision;
        // Escrow not yet spoken for becomes this round's reward budget, so an
        // appeal deposit funds the appeal panel and cannot be paid out twice.
        let reward_budget = docket.unbudgeted_lamports;

        let panel = &mut ctx.accounts.panel;
        panel.docket_id = docket_id;
        panel.round = round;
        panel.bench_revision = bench_revision;
        panel.panel_size = panel_size;
        panel.committed = 0;
        panel.revealed = 0;
        panel.commit_deadline = commit_deadline;
        panel.reveal_deadline = reveal_deadline;
        panel.composition_commitment = composition_commitment;
        panel.reward_budget = reward_budget;
        panel.opened_at = now;
        panel.tally = Vec::new();
        panel.reason_tally = [0u8; 3];
        panel.fingerprint_chain = [0u8; 32];
        panel.closed = false;
        panel.bump = ctx.bumps.panel;

        let docket = &mut ctx.accounts.docket;
        docket.unbudgeted_lamports = 0;
        docket.last_panel_size = panel_size;
        docket.status = DocketStatus::UnderReview;

        emit!(RoundOpened {
            docket_id,
            round,
            panel_size,
            bench_revision,
            composition_commitment,
            commit_deadline,
            reveal_deadline,
        });
        Ok(())
    }

    /// Publish a sealed opinion.
    ///
    /// The commitment is opaque, so jurors deliberating in the same round learn
    /// nothing from each other -- which is the only independence property this
    /// program can actually enforce. It does not make the models independent of
    /// one another; correlated error across models is not something any amount
    /// of protocol design removes.
    pub fn commit_opinion(ctx: Context<CommitOpinion>, commitment: [u8; 32]) -> Result<()> {
        require!(ctx.accounts.juror_record.active, BenchError::JurorNotActive);

        let panel = &ctx.accounts.panel;
        require!(!panel.closed, BenchError::RoundClosed);
        let now = Clock::get()?.unix_timestamp;
        require!(now <= panel.commit_deadline, BenchError::CommitWindowClosed);
        require_gt!(panel.panel_size, panel.committed, BenchError::PanelFull);

        let bond = ctx.accounts.bench.juror_bond_lamports;
        if bond > 0 {
            anchor_lang::system_program::transfer(
                CpiContext::new(
                    ctx.accounts.system_program.to_account_info(),
                    anchor_lang::system_program::Transfer {
                        from: ctx.accounts.juror.to_account_info(),
                        to: ctx.accounts.opinion.to_account_info(),
                    },
                ),
                bond,
            )?;
        }

        let docket_id = ctx.accounts.docket.docket_id;
        let round = ctx.accounts.docket.round;

        let opinion = &mut ctx.accounts.opinion;
        opinion.docket_id = docket_id;
        opinion.round = round;
        opinion.juror = ctx.accounts.juror.key();
        opinion.commitment = commitment;
        opinion.committed_at = now;
        opinion.bond_lamports = bond;
        opinion.revealed = false;
        opinion.revealed_at = 0;
        opinion.outcome = Outcome::unadjudicable();
        opinion.reason = None;
        opinion.rationale_hash = [0u8; 32];
        opinion.model_fingerprint = [0u8; 32];
        opinion.is_dissent = false;
        opinion.dissent_marked = false;
        opinion.slashed = false;
        opinion.bond_settled = false;
        opinion.reward_claimed = false;
        opinion.bump = ctx.bumps.opinion;

        let panel = &mut ctx.accounts.panel;
        panel.committed = panel
            .committed
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;

        let juror_record = &mut ctx.accounts.juror_record;
        juror_record.commits = juror_record
            .commits
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;

        emit!(OpinionCommitted {
            docket_id,
            round,
            juror: ctx.accounts.juror.key(),
            commitment,
            committed_at: now,
        });
        Ok(())
    }

    /// Reveal an opinion. The program recomputes the commitment from the
    /// revealed values and refuses anything that does not reproduce it.
    ///
    /// Reveals only open once the commit phase is over -- either its deadline
    /// passed, or every seat is filled so no further commitment is possible.
    /// Without that rule a late juror could read a revealed vote and commit to
    /// the same position, and the commitment scheme would be decorative.
    pub fn reveal_opinion(
        ctx: Context<RevealOpinion>,
        verdict_kind: VerdictKind,
        claimant_bps: u16,
        reason: Option<UnadjudicableReason>,
        rationale_hash: [u8; 32],
        model_fingerprint: [u8; 32],
        salt: [u8; 32],
    ) -> Result<()> {
        let panel = &ctx.accounts.panel;
        require!(!panel.closed, BenchError::RoundClosed);
        require!(
            !ctx.accounts.opinion.revealed,
            BenchError::AlreadyRevealed
        );

        let now = Clock::get()?.unix_timestamp;
        let commit_phase_over = now > panel.commit_deadline || panel.committed >= panel.panel_size;
        require!(commit_phase_over, BenchError::CommitWindowOpen);
        require!(now <= panel.reveal_deadline, BenchError::RevealWindowClosed);

        // Checked against the raw argument, before normalisation. `Outcome::new`
        // zeroes a share on a non-split label as defence in depth, and that would
        // otherwise swallow a caller error rather than report it.
        if !matches!(verdict_kind, VerdictKind::Split) {
            require!(claimant_bps == 0, BenchError::BpsOnNonSplitVerdict);
        }
        let outcome = Outcome::new(verdict_kind, claimant_bps);
        outcome.validate(reason)?;

        let opinion = &ctx.accounts.opinion;
        let expected = opinion_commitment(
            opinion.docket_id,
            opinion.round,
            &opinion.juror,
            &outcome,
            reason,
            &rationale_hash,
            &model_fingerprint,
            &salt,
        );
        require!(
            expected == opinion.commitment,
            BenchError::CommitmentMismatch
        );

        let docket_id = opinion.docket_id;
        let round = opinion.round;
        let juror = opinion.juror;

        let opinion = &mut ctx.accounts.opinion;
        opinion.revealed = true;
        opinion.revealed_at = now;
        opinion.outcome = outcome;
        opinion.reason = reason;
        opinion.rationale_hash = rationale_hash;
        opinion.model_fingerprint = model_fingerprint;

        let panel = &mut ctx.accounts.panel;
        panel.revealed = panel
            .revealed
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;
        panel.record_vote(outcome)?;
        if let Some(reason) = reason {
            let slot = &mut panel.reason_tally[reason.index()];
            *slot = slot.checked_add(1).ok_or(BenchError::MathOverflow)?;
        }
        // Running hash chain over the fingerprints in reveal order. Committing
        // to the sequence needs no extra accounts at seal time, and the reveal
        // events carry the order a verifier replays.
        panel.fingerprint_chain =
            hashv(&[&panel.fingerprint_chain, &model_fingerprint, juror.as_ref()]).to_bytes();

        let juror_record = &mut ctx.accounts.juror_record;
        juror_record.reveals = juror_record
            .reveals
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;

        emit!(OpinionRevealed {
            docket_id,
            round,
            juror,
            outcome,
            reason,
            rationale_hash,
            model_fingerprint,
            revealed_at: now,
        });
        Ok(())
    }

    /// Seal the round.
    ///
    /// Writes the verdict, the ruling and rationale hashes, the evidence and
    /// criteria the case was decided on, and the revealed panel composition.
    /// There is no instruction that edits a `Ruling` afterwards. A correction
    /// is a new round through the appeal path, which leaves the original
    /// standing and readable beside its replacement.
    pub fn seal_ruling(
        ctx: Context<SealRuling>,
        ruling_text_hash: [u8; 32],
        rationale_hash: [u8; 32],
        roster_hash: [u8; 32],
        prompt_template_hash: [u8; 32],
        composition_salt: [u8; 32],
    ) -> Result<()> {
        let panel = &ctx.accounts.panel;
        require!(!panel.closed, BenchError::RoundClosed);

        let now = Clock::get()?.unix_timestamp;
        // Seal once the reveal window closes, or as soon as everyone who
        // committed has spoken -- nothing further can arrive in that case.
        let reveal_phase_over = now > panel.reveal_deadline || panel.revealed >= panel.committed;
        require!(reveal_phase_over, BenchError::RoundStillOpen);
        require_gte!(panel.revealed, panel.quorum(), BenchError::QuorumNotMet);

        // The operator's pre-commitment is checked here, against a preimage
        // that was fixed before the first model ran.
        let expected = composition_commitment(
            panel.docket_id,
            panel.round,
            &roster_hash,
            &prompt_template_hash,
            &composition_salt,
        );
        require!(
            expected == panel.composition_commitment,
            BenchError::CompositionMismatch
        );

        let decision = decide(panel)?;
        let evidence_hash = ctx.accounts.docket.evidence_hash;
        let criteria_hash = ctx.accounts.docket.criteria_hash;
        let docket_id = panel.docket_id;
        let round = panel.round;
        let panel_size = panel.panel_size;
        let revealed_count = panel.revealed;
        let bench_revision = panel.bench_revision;
        let panel_fingerprint = panel.fingerprint_chain;

        // Reward pool for this round, then an equal share per juror who spoke.
        // Dissenters are paid exactly like the majority: paying only the
        // winning side prices honest disagreement and the panel learns to
        // converge for money rather than for reasons.
        let reward_pool = panel
            .reward_budget
            .checked_mul(u64::from(ctx.accounts.bench.juror_reward_bps))
            .ok_or(BenchError::MathOverflow)?
            / BPS_DENOMINATOR;
        let reward_per_juror = reward_pool / u64::from(revealed_count);

        let ruling = &mut ctx.accounts.ruling;
        ruling.docket_id = docket_id;
        ruling.round = round;
        ruling.verdict_kind = decision.outcome.kind;
        ruling.claimant_bps = decision.outcome.claimant_bps;
        ruling.unadjudicable_reason = decision.reason;
        ruling.no_majority = decision.no_majority;
        ruling.ruling_text_hash = ruling_text_hash;
        ruling.rationale_hash = rationale_hash;
        ruling.evidence_hash = evidence_hash;
        ruling.criteria_hash = criteria_hash;
        ruling.roster_hash = roster_hash;
        ruling.prompt_template_hash = prompt_template_hash;
        ruling.panel_fingerprint = panel_fingerprint;
        ruling.bench_revision = bench_revision;
        ruling.panel_size = panel_size;
        ruling.revealed_count = revealed_count;
        ruling.dissent_count = decision.dissent_count;
        ruling.consensus_bps = decision.consensus_bps;
        ruling.reward_per_juror = reward_per_juror;
        ruling.rewards_claimed = 0;
        ruling.residue_swept = false;
        ruling.sealed_at = now;
        ruling.sealed_by = ctx.accounts.authority.key();
        ruling.bump = ctx.bumps.ruling;

        let panel = &mut ctx.accounts.panel;
        panel.closed = true;

        let docket = &mut ctx.accounts.docket;
        docket.status = DocketStatus::Sealed;
        docket.sealed_round = round;
        docket.sealed_at = now;

        let bench = &mut ctx.accounts.bench;
        // Case-unit counters move once per docket; an appeal re-seals the same
        // case and must not be counted as a second case.
        if round == 0 {
            bench.total_sealed = bench
                .total_sealed
                .checked_add(1)
                .ok_or(BenchError::MathOverflow)?;
            if decision.dissent_count > 0 {
                bench.total_dissenting_cases = bench
                    .total_dissenting_cases
                    .checked_add(1)
                    .ok_or(BenchError::MathOverflow)?;
            }
        }
        // Vote-unit counters move on every round, because every round produces
        // real opinions. These are different denominators from the above.
        bench.total_opinions = bench
            .total_opinions
            .checked_add(u64::from(revealed_count))
            .ok_or(BenchError::MathOverflow)?;

        emit!(RulingSealed {
            docket_id,
            round,
            outcome: decision.outcome,
            unadjudicable_reason: decision.reason,
            no_majority: decision.no_majority,
            ruling_text_hash,
            rationale_hash,
            evidence_hash,
            roster_hash,
            panel_fingerprint,
            bench_revision,
            panel_size,
            revealed_count,
            dissent_count: decision.dissent_count,
            consensus_bps: decision.consensus_bps,
            sealed_at: now,
        });
        Ok(())
    }

    /// Flag one revealed opinion as a minority position.
    ///
    /// Permissionless and deterministic: the program compares the opinion to
    /// the sealed outcome itself, so no caller gets to assert who dissented.
    /// The opinion account already holds the dissent; this materialises the
    /// flag and the per-juror counter that the roster statistics read.
    pub fn mark_dissent(ctx: Context<MarkDissent>) -> Result<()> {
        let opinion = &ctx.accounts.opinion;
        require!(opinion.revealed, BenchError::NotRevealed);
        require!(!opinion.dissent_marked, BenchError::AlreadyMarked);

        let ruling = &ctx.accounts.ruling;
        let majority_outcome = Outcome {
            kind: ruling.verdict_kind,
            claimant_bps: ruling.claimant_bps,
        };
        // A round that never converged has no majority to be outside of, so
        // every juror who did not join the largest bloc is recorded as a
        // dissent against the published `Unadjudicable` result.
        let is_dissent = opinion.outcome != majority_outcome;

        let outcome = opinion.outcome;
        let reason = opinion.reason;
        let rationale_hash = opinion.rationale_hash;
        let model_fingerprint = opinion.model_fingerprint;
        let juror = opinion.juror;
        let docket_id = opinion.docket_id;
        let round = opinion.round;

        let opinion = &mut ctx.accounts.opinion;
        opinion.is_dissent = is_dissent;
        opinion.dissent_marked = true;

        if is_dissent {
            let juror_record = &mut ctx.accounts.juror_record;
            juror_record.dissents = juror_record
                .dissents
                .checked_add(1)
                .ok_or(BenchError::MathOverflow)?;

            let bench = &mut ctx.accounts.bench;
            bench.total_dissenting_opinions = bench
                .total_dissenting_opinions
                .checked_add(1)
                .ok_or(BenchError::MathOverflow)?;

            emit!(DissentRecorded {
                docket_id,
                round,
                juror,
                outcome,
                reason,
                rationale_hash,
                model_fingerprint,
                majority_outcome,
            });
        }
        Ok(())
    }

    /// Close an original hearing that never reached a quorum.
    ///
    /// Dismissal is not a verdict. A case nobody could rule on and a case ruled
    /// a draw are different facts, and only the second one belongs in a
    /// denominator that divides by sealed cases.
    pub fn dismiss_docket(ctx: Context<DismissDocket>) -> Result<()> {
        let panel = &ctx.accounts.panel;
        require!(!panel.closed, BenchError::RoundClosed);
        require_eq!(panel.round, 0, BenchError::RoundMismatch);

        let now = Clock::get()?.unix_timestamp;
        require!(now > panel.reveal_deadline, BenchError::RoundStillOpen);
        require_gt!(panel.quorum(), panel.revealed, BenchError::QuorumStillReachable);

        let refund = panel.reward_budget;
        let docket_id = panel.docket_id;
        let revealed = panel.revealed;
        let quorum = panel.quorum();

        debit_pda(
            &ctx.accounts.docket.to_account_info(),
            &ctx.accounts.filer.to_account_info(),
            refund,
        )?;

        let panel = &mut ctx.accounts.panel;
        panel.closed = true;
        panel.reward_budget = 0;

        let docket = &mut ctx.accounts.docket;
        docket.status = DocketStatus::Dismissed;
        docket.deposit_lamports = docket
            .deposit_lamports
            .checked_sub(refund)
            .ok_or(BenchError::MathOverflow)?;

        emit!(DocketDismissed {
            docket_id,
            round: 0,
            revealed,
            quorum,
            refunded_lamports: refund,
        });
        Ok(())
    }

    /// Ask for a wider panel.
    ///
    /// The deposit escalates with each round. Appeals are capped, because an
    /// unlimited right to re-roll lets the better funded party grind until a
    /// panel drifts their way, which is the exact failure appeals exist to
    /// correct.
    pub fn file_appeal(ctx: Context<FileAppeal>, deposit_lamports: u64) -> Result<()> {
        let docket = &ctx.accounts.docket;
        require!(
            matches!(docket.status, DocketStatus::Sealed),
            BenchError::InvalidDocketStatus
        );
        require_gt!(
            MAX_APPEAL_ROUNDS,
            docket.appeal_count,
            BenchError::AppealLimitReached
        );

        let prior = &ctx.accounts.prior_ruling;
        require_eq!(prior.round, docket.sealed_round, BenchError::PriorRulingMismatch);

        let required = docket
            .deposit_lamports
            .checked_mul(APPEAL_DEPOSIT_MULTIPLIER)
            .ok_or(BenchError::MathOverflow)?;
        require_gte!(
            deposit_lamports,
            required,
            BenchError::AppealDepositTooSmall
        );

        let now = Clock::get()?.unix_timestamp;
        let round = docket
            .round
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;
        let docket_id = docket.docket_id;
        let prior_outcome = Outcome {
            kind: prior.verdict_kind,
            claimant_bps: prior.claimant_bps,
        };

        anchor_lang::system_program::transfer(
            CpiContext::new(
                ctx.accounts.system_program.to_account_info(),
                anchor_lang::system_program::Transfer {
                    from: ctx.accounts.appellant.to_account_info(),
                    to: ctx.accounts.docket.to_account_info(),
                },
            ),
            deposit_lamports,
        )?;

        let appeal = &mut ctx.accounts.appeal;
        appeal.docket_id = docket_id;
        appeal.round = round;
        appeal.appellant = ctx.accounts.appellant.key();
        appeal.deposit_lamports = deposit_lamports;
        appeal.outcome = None;
        appeal.heard = false;
        appeal.reversed_outcome = false;
        appeal.prior_outcome = prior_outcome;
        appeal.resulting_outcome = None;
        appeal.panel_size = 0;
        appeal.bench_revision = ctx.accounts.bench.current_revision;
        appeal.filed_at = now;
        appeal.decided_at = 0;
        appeal.bump = ctx.bumps.appeal;

        let docket = &mut ctx.accounts.docket;
        docket.status = DocketStatus::Appealed;
        docket.round = round;
        docket.appeal_count = docket
            .appeal_count
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;
        docket.deposit_lamports = docket
            .deposit_lamports
            .checked_add(deposit_lamports)
            .ok_or(BenchError::MathOverflow)?;
        docket.unbudgeted_lamports = docket
            .unbudgeted_lamports
            .checked_add(deposit_lamports)
            .ok_or(BenchError::MathOverflow)?;

        emit!(AppealFiled {
            docket_id,
            round,
            appellant: ctx.accounts.appellant.key(),
            deposit_lamports,
            prior_outcome,
            filed_at: now,
        });
        Ok(())
    }

    /// Record what an appeal round did to the ruling it challenged.
    ///
    /// Permissionless: both rulings are on chain, so the comparison is a fact
    /// rather than a report. `Reversed` means the outcome value changed --
    /// a different label, or a different claimant share on a split. A reworded
    /// rationale over the same outcome is `Modified`.
    pub fn resolve_appeal(ctx: Context<ResolveAppeal>) -> Result<()> {
        require!(
            ctx.accounts.appeal.outcome.is_none(),
            BenchError::AppealAlreadyResolved
        );

        let appeal = &ctx.accounts.appeal;
        let prior = &ctx.accounts.prior_ruling;
        let current = &ctx.accounts.ruling;
        require_eq!(current.round, appeal.round, BenchError::RoundMismatch);
        require_eq!(
            prior.round,
            appeal.round.saturating_sub(1),
            BenchError::PriorRulingMismatch
        );

        let prior_outcome = Outcome {
            kind: prior.verdict_kind,
            claimant_bps: prior.claimant_bps,
        };
        let resulting_outcome = Outcome {
            kind: current.verdict_kind,
            claimant_bps: current.claimant_bps,
        };

        let reversed = resulting_outcome != prior_outcome;
        let outcome = if reversed {
            AppealOutcome::Reversed
        } else if current.ruling_text_hash != prior.ruling_text_hash
            || current.rationale_hash != prior.rationale_hash
        {
            AppealOutcome::Modified
        } else {
            AppealOutcome::Affirmed
        };

        let now = Clock::get()?.unix_timestamp;
        let docket_id = appeal.docket_id;
        let round = appeal.round;
        let panel_size = current.panel_size;
        let bench_revision = current.bench_revision;

        let appeal = &mut ctx.accounts.appeal;
        appeal.outcome = Some(outcome);
        appeal.heard = outcome.was_heard();
        appeal.reversed_outcome = reversed;
        appeal.resulting_outcome = Some(resulting_outcome);
        appeal.panel_size = panel_size;
        appeal.bench_revision = bench_revision;
        appeal.decided_at = now;

        let bench = &mut ctx.accounts.bench;
        bench.total_appeals_heard = bench
            .total_appeals_heard
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;
        if reversed {
            bench.total_appeals_reversed = bench
                .total_appeals_reversed
                .checked_add(1)
                .ok_or(BenchError::MathOverflow)?;
        }

        emit!(AppealResolved {
            docket_id,
            round,
            outcome,
            heard: true,
            reversed_outcome: reversed,
            prior_outcome,
            resulting_outcome: Some(resulting_outcome),
            decided_at: now,
        });
        Ok(())
    }

    /// Close an appeal round that never reached a quorum.
    ///
    /// The deposit goes back and the ruling under appeal stays in force. The
    /// appeal is recorded as `DismissedUnheard` and stays out of the reversal
    /// denominator: no wider panel ever looked at this case, and counting it
    /// would push the published reversal rate down for free.
    pub fn dismiss_appeal_unheard(ctx: Context<DismissAppealUnheard>) -> Result<()> {
        require!(
            ctx.accounts.appeal.outcome.is_none(),
            BenchError::AppealAlreadyResolved
        );

        let panel = &ctx.accounts.panel;
        require!(!panel.closed, BenchError::RoundClosed);
        require_gt!(panel.round, 0, BenchError::RoundMismatch);

        let now = Clock::get()?.unix_timestamp;
        require!(now > panel.reveal_deadline, BenchError::RoundStillOpen);
        require_gt!(panel.quorum(), panel.revealed, BenchError::QuorumStillReachable);

        let refund = panel.reward_budget;
        let docket_id = panel.docket_id;
        let round = panel.round;
        let revealed = panel.revealed;
        let quorum = panel.quorum();
        let prior_outcome = ctx.accounts.appeal.prior_outcome;

        debit_pda(
            &ctx.accounts.docket.to_account_info(),
            &ctx.accounts.appellant.to_account_info(),
            refund,
        )?;

        let panel = &mut ctx.accounts.panel;
        panel.closed = true;
        panel.reward_budget = 0;

        let appeal = &mut ctx.accounts.appeal;
        appeal.outcome = Some(AppealOutcome::DismissedUnheard);
        appeal.heard = false;
        appeal.reversed_outcome = false;
        appeal.decided_at = now;

        let docket = &mut ctx.accounts.docket;
        // The ruling under appeal remains in force; `sealed_round` is untouched.
        docket.status = DocketStatus::Sealed;
        docket.deposit_lamports = docket
            .deposit_lamports
            .checked_sub(refund)
            .ok_or(BenchError::MathOverflow)?;

        emit!(DocketDismissed {
            docket_id,
            round,
            revealed,
            quorum,
            refunded_lamports: refund,
        });
        emit!(AppealResolved {
            docket_id,
            round,
            outcome: AppealOutcome::DismissedUnheard,
            heard: false,
            reversed_outcome: false,
            prior_outcome,
            resulting_outcome: None,
            decided_at: now,
        });
        Ok(())
    }

    /// Slash a juror who committed and then never revealed.
    ///
    /// Withholding a reveal is the one move that breaks a commit-reveal panel:
    /// a juror who dislikes where the round is heading can simply vanish. The
    /// penalty is tiered by strike count and never reaches the whole bond. A
    /// first-offence total burn would price an outage exactly like sustained
    /// bad faith, and a juror who can lose everything for one missed reveal
    /// learns to file the safe majority opinion instead of an honest minority
    /// one -- which would destroy the thing this bench exists to record.
    pub fn slash_absent_juror(ctx: Context<SlashAbsentJuror>) -> Result<()> {
        let panel = &ctx.accounts.panel;
        let opinion = &ctx.accounts.opinion;
        require!(!opinion.revealed, BenchError::NotAbsent);
        require!(!opinion.slashed, BenchError::BondAlreadySettled);

        let now = Clock::get()?.unix_timestamp;
        require!(now > panel.reveal_deadline, BenchError::RoundStillOpen);

        let strike = ctx
            .accounts
            .juror_record
            .strikes
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;
        let tier_index = (strike as usize)
            .saturating_sub(1)
            .min(SLASH_TIER_BPS.len() - 1);
        let tier_bps = SLASH_TIER_BPS[tier_index];

        let bond = opinion.bond_lamports;
        let slashed = bond
            .checked_mul(tier_bps)
            .ok_or(BenchError::MathOverflow)?
            / BPS_DENOMINATOR;
        let returned = bond.checked_sub(slashed).ok_or(BenchError::MathOverflow)?;

        let docket_id = opinion.docket_id;
        let round = opinion.round;
        let juror = opinion.juror;

        debit_pda(
            &ctx.accounts.opinion.to_account_info(),
            &ctx.accounts.treasury.to_account_info(),
            slashed,
        )?;

        let opinion = &mut ctx.accounts.opinion;
        opinion.slashed = true;
        // What survives the slash stays claimable by the juror.
        opinion.bond_lamports = returned;

        let juror_record = &mut ctx.accounts.juror_record;
        juror_record.strikes = strike;
        juror_record.slashed_lamports = juror_record
            .slashed_lamports
            .checked_add(slashed)
            .ok_or(BenchError::MathOverflow)?;

        emit!(JurorSlashed {
            docket_id,
            round,
            juror,
            strike,
            tier_bps,
            slashed_lamports: slashed,
            returned_lamports: returned,
        });
        Ok(())
    }

    /// Return whatever is left of a juror's bond once the round is closed.
    ///
    /// The opinion account itself is never closed -- draining it to zero would
    /// let the runtime delete a minority opinion the archive is meant to keep.
    /// Only the balance above the rent floor moves.
    pub fn claim_juror_bond(ctx: Context<ClaimJurorBond>) -> Result<()> {
        require!(ctx.accounts.panel.closed, BenchError::RoundStillOpen);
        require!(
            !ctx.accounts.opinion.bond_settled,
            BenchError::BondAlreadySettled
        );

        let amount = free_balance(&ctx.accounts.opinion.to_account_info())?;
        debit_pda(
            &ctx.accounts.opinion.to_account_info(),
            &ctx.accounts.juror.to_account_info(),
            amount,
        )?;

        let opinion = &mut ctx.accounts.opinion;
        opinion.bond_settled = true;
        opinion.bond_lamports = 0;
        Ok(())
    }

    /// Pay one juror's share of the round's reward pool.
    ///
    /// Every juror who revealed is paid the same amount whether or not their
    /// opinion carried the day.
    pub fn claim_juror_reward(ctx: Context<ClaimJurorReward>) -> Result<()> {
        require!(ctx.accounts.opinion.revealed, BenchError::NotRevealed);
        require!(
            !ctx.accounts.opinion.reward_claimed,
            BenchError::RewardAlreadyClaimed
        );

        let amount = ctx.accounts.ruling.reward_per_juror;
        debit_pda(
            &ctx.accounts.docket.to_account_info(),
            &ctx.accounts.juror.to_account_info(),
            amount,
        )?;

        let opinion = &mut ctx.accounts.opinion;
        opinion.reward_claimed = true;

        let ruling = &mut ctx.accounts.ruling;
        ruling.rewards_claimed = ruling
            .rewards_claimed
            .checked_add(1)
            .ok_or(BenchError::MathOverflow)?;

        let docket = &mut ctx.accounts.docket;
        docket.deposit_lamports = docket.deposit_lamports.saturating_sub(amount);
        Ok(())
    }

    /// Move the treasury cut, plus any reward nobody came for, out of a docket.
    ///
    /// Gated on a claim window rather than on a claim count, so a juror who
    /// never shows up cannot strand the remainder forever.
    pub fn sweep_docket_residue(ctx: Context<SweepDocketResidue>) -> Result<()> {
        require!(
            !ctx.accounts.ruling.residue_swept,
            BenchError::AlreadySwept
        );

        let now = Clock::get()?.unix_timestamp;
        let opens_at = ctx
            .accounts
            .ruling
            .sealed_at
            .checked_add(REWARD_CLAIM_WINDOW)
            .ok_or(BenchError::MathOverflow)?;
        require!(now >= opens_at, BenchError::ClaimWindowOpen);

        let amount = free_balance(&ctx.accounts.docket.to_account_info())?;
        debit_pda(
            &ctx.accounts.docket.to_account_info(),
            &ctx.accounts.treasury.to_account_info(),
            amount,
        )?;

        ctx.accounts.ruling.residue_swept = true;
        let docket = &mut ctx.accounts.docket;
        docket.deposit_lamports = docket.deposit_lamports.saturating_sub(amount);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Escape hatches
    //
    // Everything above needs the bench authority to move a docket forward. That
    // makes the authority a liveness dependency: an operator who simply stops
    // answering leaves a filer's deposit escrowed and, once a round is open,
    // leaves every juror's bond locked behind a `panel.closed` flag only the
    // authority can set. Neither is a theft -- the money is not going anywhere
    // -- but "not stolen" is not the same as "recoverable", and a protocol that
    // can only be unwound by the party that abandoned it is not finished.
    //
    // The two instructions below are the way out, and both are permissionless.
    // Gating them on the authority would reintroduce exactly the dependency
    // they exist to remove.
    // -----------------------------------------------------------------------

    /// Take back a docket that no panel was ever seated for.
    ///
    /// Only the filer, only while the docket is still `Filed`, and only after
    /// the bench's grace period -- which gives the operator a fair window to
    /// open a round before the case can be pulled out from under it. Once a
    /// round opens this path closes for good, because from that moment jurors
    /// have posted bonds against the case.
    pub fn withdraw_docket(ctx: Context<WithdrawDocket>) -> Result<()> {
        let docket = &ctx.accounts.docket;
        require!(
            matches!(docket.status, DocketStatus::Filed),
            BenchError::InvalidDocketStatus
        );

        let now = Clock::get()?.unix_timestamp;
        let opens_at = docket
            .filed_at
            .checked_add(ctx.accounts.bench.filed_withdraw_grace)
            .ok_or(BenchError::MathOverflow)?;
        require!(now >= opens_at, BenchError::GracePeriodActive);

        let refund = docket.unbudgeted_lamports;
        let docket_id = docket.docket_id;

        debit_pda(
            &ctx.accounts.docket.to_account_info(),
            &ctx.accounts.filer.to_account_info(),
            refund,
        )?;

        let docket = &mut ctx.accounts.docket;
        // Withdrawn before anyone looked at it. That is a case nobody ruled on,
        // which is what `Dismissed` means -- it is not a verdict and it never
        // enters a denominator that divides by sealed cases.
        docket.status = DocketStatus::Dismissed;
        docket.unbudgeted_lamports = 0;
        docket.deposit_lamports = docket
            .deposit_lamports
            .checked_sub(refund)
            .ok_or(BenchError::MathOverflow)?;

        emit!(DocketWithdrawn {
            docket_id,
            filer: ctx.accounts.filer.key(),
            refunded_lamports: refund,
            withdrawn_at: now,
        });
        Ok(())
    }

    /// Close an original round the operator stopped answering for.
    ///
    /// Callable by anyone once the reveal deadline plus the bench's grace has
    /// passed, and deliberately callable **even when the round had the votes to
    /// be sealed** -- an abandoned round with a quorum is the case this exists
    /// for. It cannot seal in the operator's place: sealing requires the panel
    /// composition preimage, which only the operator holds, so no ruling can be
    /// produced here and none is invented.
    ///
    /// Jurors get their bonds back but no reward: a reward share lives on a
    /// `Ruling`, and no ruling exists. That asymmetry is real and is documented
    /// rather than hidden -- an abandoned round costs jurors their work, which
    /// is one more reason the grace period is long.
    pub fn force_close_round(ctx: Context<ForceCloseRound>) -> Result<()> {
        let panel = &ctx.accounts.panel;
        require!(!panel.closed, BenchError::RoundClosed);
        require_eq!(panel.round, 0, BenchError::RoundMismatch);

        let now = Clock::get()?.unix_timestamp;
        let opens_at = panel
            .reveal_deadline
            .checked_add(ctx.accounts.bench.force_close_grace)
            .ok_or(BenchError::MathOverflow)?;
        require!(now > opens_at, BenchError::GracePeriodActive);

        let refund = panel.reward_budget;
        let docket_id = panel.docket_id;
        let revealed = panel.revealed;
        let quorum = panel.quorum();
        let was_sealable = revealed >= quorum;

        debit_pda(
            &ctx.accounts.docket.to_account_info(),
            &ctx.accounts.filer.to_account_info(),
            refund,
        )?;

        let panel = &mut ctx.accounts.panel;
        panel.closed = true;
        panel.reward_budget = 0;

        let docket = &mut ctx.accounts.docket;
        docket.status = DocketStatus::Dismissed;
        docket.deposit_lamports = docket
            .deposit_lamports
            .checked_sub(refund)
            .ok_or(BenchError::MathOverflow)?;

        emit!(RoundForceClosed {
            docket_id,
            round: 0,
            revealed,
            quorum,
            was_sealable,
            closed_by: ctx.accounts.closer.key(),
            refunded_lamports: refund,
            closed_at: now,
        });
        Ok(())
    }

    /// Close an appeal round the operator stopped answering for.
    ///
    /// The ruling under appeal stays in force -- `docket.sealed_round` is not
    /// touched -- and the appeal is recorded `DismissedUnheard` with
    /// `heard = false`. Jurors may have revealed here, but no comparable
    /// outcome was ever produced, and an appeal with no outcome cannot enter a
    /// reversal denominator without pushing the published rate down for free.
    pub fn force_close_appeal_round(ctx: Context<ForceCloseAppealRound>) -> Result<()> {
        let panel = &ctx.accounts.panel;
        require!(!panel.closed, BenchError::RoundClosed);
        require_gt!(panel.round, 0, BenchError::RoundMismatch);
        require!(
            ctx.accounts.appeal.outcome.is_none(),
            BenchError::AppealAlreadyResolved
        );

        let now = Clock::get()?.unix_timestamp;
        let opens_at = panel
            .reveal_deadline
            .checked_add(ctx.accounts.bench.force_close_grace)
            .ok_or(BenchError::MathOverflow)?;
        require!(now > opens_at, BenchError::GracePeriodActive);

        let refund = panel.reward_budget;
        let docket_id = panel.docket_id;
        let round = panel.round;
        let revealed = panel.revealed;
        let quorum = panel.quorum();
        let was_sealable = revealed >= quorum;
        let prior_outcome = ctx.accounts.appeal.prior_outcome;

        debit_pda(
            &ctx.accounts.docket.to_account_info(),
            &ctx.accounts.appellant.to_account_info(),
            refund,
        )?;

        let panel = &mut ctx.accounts.panel;
        panel.closed = true;
        panel.reward_budget = 0;

        let appeal = &mut ctx.accounts.appeal;
        appeal.outcome = Some(AppealOutcome::DismissedUnheard);
        appeal.heard = false;
        appeal.reversed_outcome = false;
        appeal.decided_at = now;

        let docket = &mut ctx.accounts.docket;
        // The ruling under appeal survives an appeal that produced nothing.
        docket.status = DocketStatus::Sealed;
        docket.deposit_lamports = docket
            .deposit_lamports
            .checked_sub(refund)
            .ok_or(BenchError::MathOverflow)?;

        emit!(RoundForceClosed {
            docket_id,
            round,
            revealed,
            quorum,
            was_sealable,
            closed_by: ctx.accounts.closer.key(),
            refunded_lamports: refund,
            closed_at: now,
        });
        emit!(AppealResolved {
            docket_id,
            round,
            outcome: AppealOutcome::DismissedUnheard,
            heard: false,
            reversed_outcome: false,
            prior_outcome,
            resulting_outcome: None,
            decided_at: now,
        });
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
pub struct UpdateBenchRevision<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(mut, seeds = [b"bench"], bump = bench.bump, has_one = authority)]
    pub bench: Account<'info, Bench>,
    #[account(
        init,
        payer = authority,
        space = 8 + BenchRevision::INIT_SPACE,
        seeds = [b"revision", bench.current_revision.saturating_add(1).to_le_bytes().as_ref()],
        bump
    )]
    pub revision: Account<'info, BenchRevision>,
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

#[derive(Accounts)]
pub struct FileDocket<'info> {
    #[account(mut)]
    pub filer: Signer<'info>,
    #[account(mut, seeds = [b"bench"], bump = bench.bump)]
    pub bench: Account<'info, Bench>,
    // The case number comes from the bench counter, so the docket PDA seed is
    // deterministic and unique. Clients derive the same seed from the current
    // on-chain counter value.
    #[account(
        init,
        payer = filer,
        space = 8 + Docket::INIT_SPACE,
        seeds = [b"docket", bench.docket_counter.to_le_bytes().as_ref()],
        bump
    )]
    pub docket: Account<'info, Docket>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct OpenRound<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(seeds = [b"bench"], bump = bench.bump, has_one = authority)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"docket", docket.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump
    )]
    pub docket: Account<'info, Docket>,
    #[account(
        init,
        payer = authority,
        space = 8 + Panel::INIT_SPACE,
        seeds = [b"panel", docket.docket_id.to_le_bytes().as_ref(), &[docket.round]],
        bump
    )]
    pub panel: Account<'info, Panel>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct CommitOpinion<'info> {
    #[account(mut)]
    pub juror: Signer<'info>,
    #[account(seeds = [b"bench"], bump = bench.bump)]
    pub bench: Account<'info, Bench>,
    #[account(
        seeds = [b"docket", docket.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump
    )]
    pub docket: Account<'info, Docket>,
    #[account(
        mut,
        seeds = [b"panel", docket.docket_id.to_le_bytes().as_ref(), &[docket.round]],
        bump = panel.bump
    )]
    pub panel: Account<'info, Panel>,
    #[account(
        mut,
        seeds = [b"juror", juror.key().as_ref()],
        bump = juror_record.bump
    )]
    pub juror_record: Account<'info, Juror>,
    #[account(
        init,
        payer = juror,
        space = 8 + JurorOpinion::INIT_SPACE,
        seeds = [
            b"opinion",
            docket.docket_id.to_le_bytes().as_ref(),
            &[docket.round],
            juror.key().as_ref()
        ],
        bump
    )]
    pub opinion: Account<'info, JurorOpinion>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct RevealOpinion<'info> {
    pub juror: Signer<'info>,
    #[account(
        mut,
        seeds = [
            b"opinion",
            opinion.docket_id.to_le_bytes().as_ref(),
            &[opinion.round],
            juror.key().as_ref()
        ],
        bump = opinion.bump,
        constraint = opinion.juror == juror.key() @ BenchError::ForeignOpinionAccount
    )]
    pub opinion: Account<'info, JurorOpinion>,
    #[account(
        mut,
        seeds = [b"panel", opinion.docket_id.to_le_bytes().as_ref(), &[opinion.round]],
        bump = panel.bump
    )]
    pub panel: Account<'info, Panel>,
    #[account(
        mut,
        seeds = [b"juror", juror.key().as_ref()],
        bump = juror_record.bump
    )]
    pub juror_record: Account<'info, Juror>,
}

#[derive(Accounts)]
pub struct SealRuling<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(mut, seeds = [b"bench"], bump = bench.bump, has_one = authority)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"docket", docket.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump
    )]
    pub docket: Account<'info, Docket>,
    #[account(
        mut,
        seeds = [b"panel", docket.docket_id.to_le_bytes().as_ref(), &[docket.round]],
        bump = panel.bump
    )]
    pub panel: Account<'info, Panel>,
    // `init` is what makes a seal final: sealing the same round twice fails on
    // "account already in use" rather than quietly overwriting a ruling.
    #[account(
        init,
        payer = authority,
        space = 8 + Ruling::INIT_SPACE,
        seeds = [b"ruling", docket.docket_id.to_le_bytes().as_ref(), &[docket.round]],
        bump
    )]
    pub ruling: Account<'info, Ruling>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct MarkDissent<'info> {
    #[account(mut, seeds = [b"bench"], bump = bench.bump)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [
            b"opinion",
            opinion.docket_id.to_le_bytes().as_ref(),
            &[opinion.round],
            opinion.juror.as_ref()
        ],
        bump = opinion.bump
    )]
    pub opinion: Account<'info, JurorOpinion>,
    #[account(
        seeds = [b"ruling", opinion.docket_id.to_le_bytes().as_ref(), &[opinion.round]],
        bump = ruling.bump
    )]
    pub ruling: Account<'info, Ruling>,
    #[account(
        mut,
        seeds = [b"juror", opinion.juror.as_ref()],
        bump = juror_record.bump
    )]
    pub juror_record: Account<'info, Juror>,
}

#[derive(Accounts)]
pub struct DismissDocket<'info> {
    pub authority: Signer<'info>,
    /// CHECK: refund recipient, pinned to `docket.filer` by `has_one` below.
    #[account(mut)]
    pub filer: UncheckedAccount<'info>,
    #[account(seeds = [b"bench"], bump = bench.bump, has_one = authority)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"docket", docket.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump,
        has_one = filer
    )]
    pub docket: Account<'info, Docket>,
    #[account(
        mut,
        seeds = [b"panel", docket.docket_id.to_le_bytes().as_ref(), &[docket.round]],
        bump = panel.bump
    )]
    pub panel: Account<'info, Panel>,
}

#[derive(Accounts)]
pub struct FileAppeal<'info> {
    #[account(mut)]
    pub appellant: Signer<'info>,
    #[account(seeds = [b"bench"], bump = bench.bump)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"docket", docket.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump
    )]
    pub docket: Account<'info, Docket>,
    #[account(
        seeds = [b"ruling", docket.docket_id.to_le_bytes().as_ref(), &[docket.sealed_round]],
        bump = prior_ruling.bump
    )]
    pub prior_ruling: Account<'info, Ruling>,
    #[account(
        init,
        payer = appellant,
        space = 8 + Appeal::INIT_SPACE,
        seeds = [
            b"appeal",
            docket.docket_id.to_le_bytes().as_ref(),
            &[docket.round.saturating_add(1)]
        ],
        bump
    )]
    pub appeal: Account<'info, Appeal>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct ResolveAppeal<'info> {
    #[account(mut, seeds = [b"bench"], bump = bench.bump)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"appeal", appeal.docket_id.to_le_bytes().as_ref(), &[appeal.round]],
        bump = appeal.bump
    )]
    pub appeal: Account<'info, Appeal>,
    #[account(
        seeds = [
            b"ruling",
            appeal.docket_id.to_le_bytes().as_ref(),
            &[appeal.round.saturating_sub(1)]
        ],
        bump = prior_ruling.bump
    )]
    pub prior_ruling: Account<'info, Ruling>,
    #[account(
        seeds = [b"ruling", appeal.docket_id.to_le_bytes().as_ref(), &[appeal.round]],
        bump = ruling.bump
    )]
    pub ruling: Account<'info, Ruling>,
}

#[derive(Accounts)]
pub struct DismissAppealUnheard<'info> {
    pub authority: Signer<'info>,
    /// CHECK: refund recipient, pinned to `appeal.appellant` by `has_one` below.
    #[account(mut)]
    pub appellant: UncheckedAccount<'info>,
    #[account(seeds = [b"bench"], bump = bench.bump, has_one = authority)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"docket", docket.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump
    )]
    pub docket: Account<'info, Docket>,
    #[account(
        mut,
        seeds = [b"panel", docket.docket_id.to_le_bytes().as_ref(), &[docket.round]],
        bump = panel.bump
    )]
    pub panel: Account<'info, Panel>,
    #[account(
        mut,
        seeds = [b"appeal", docket.docket_id.to_le_bytes().as_ref(), &[docket.round]],
        bump = appeal.bump,
        has_one = appellant
    )]
    pub appeal: Account<'info, Appeal>,
}

#[derive(Accounts)]
pub struct SlashAbsentJuror<'info> {
    /// CHECK: pinned to `bench.treasury` by the constraint on `bench` below.
    #[account(mut)]
    pub treasury: UncheckedAccount<'info>,
    #[account(
        seeds = [b"bench"],
        bump = bench.bump,
        constraint = bench.treasury == treasury.key() @ BenchError::TreasuryMismatch
    )]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [
            b"opinion",
            opinion.docket_id.to_le_bytes().as_ref(),
            &[opinion.round],
            opinion.juror.as_ref()
        ],
        bump = opinion.bump
    )]
    pub opinion: Account<'info, JurorOpinion>,
    #[account(
        seeds = [b"panel", opinion.docket_id.to_le_bytes().as_ref(), &[opinion.round]],
        bump = panel.bump
    )]
    pub panel: Account<'info, Panel>,
    #[account(
        mut,
        seeds = [b"juror", opinion.juror.as_ref()],
        bump = juror_record.bump
    )]
    pub juror_record: Account<'info, Juror>,
}

#[derive(Accounts)]
pub struct ClaimJurorBond<'info> {
    #[account(mut)]
    pub juror: Signer<'info>,
    #[account(
        mut,
        seeds = [
            b"opinion",
            opinion.docket_id.to_le_bytes().as_ref(),
            &[opinion.round],
            juror.key().as_ref()
        ],
        bump = opinion.bump,
        constraint = opinion.juror == juror.key() @ BenchError::ForeignOpinionAccount
    )]
    pub opinion: Account<'info, JurorOpinion>,
    #[account(
        seeds = [b"panel", opinion.docket_id.to_le_bytes().as_ref(), &[opinion.round]],
        bump = panel.bump
    )]
    pub panel: Account<'info, Panel>,
}

#[derive(Accounts)]
pub struct ClaimJurorReward<'info> {
    #[account(mut)]
    pub juror: Signer<'info>,
    #[account(
        mut,
        seeds = [
            b"opinion",
            opinion.docket_id.to_le_bytes().as_ref(),
            &[opinion.round],
            juror.key().as_ref()
        ],
        bump = opinion.bump,
        constraint = opinion.juror == juror.key() @ BenchError::ForeignOpinionAccount
    )]
    pub opinion: Account<'info, JurorOpinion>,
    #[account(
        mut,
        seeds = [b"docket", opinion.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump
    )]
    pub docket: Account<'info, Docket>,
    #[account(
        mut,
        seeds = [b"ruling", opinion.docket_id.to_le_bytes().as_ref(), &[opinion.round]],
        bump = ruling.bump
    )]
    pub ruling: Account<'info, Ruling>,
}

#[derive(Accounts)]
pub struct SweepDocketResidue<'info> {
    pub authority: Signer<'info>,
    /// CHECK: pinned to `bench.treasury` by the constraint on `bench` below.
    #[account(mut)]
    pub treasury: UncheckedAccount<'info>,
    #[account(
        seeds = [b"bench"],
        bump = bench.bump,
        has_one = authority,
        constraint = bench.treasury == treasury.key() @ BenchError::TreasuryMismatch
    )]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"docket", docket.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump
    )]
    pub docket: Account<'info, Docket>,
    #[account(
        mut,
        seeds = [b"ruling", docket.docket_id.to_le_bytes().as_ref(), &[docket.sealed_round]],
        bump = ruling.bump
    )]
    pub ruling: Account<'info, Ruling>,
}

// --- Escape hatches. Note the absence of `has_one = authority` on all three:
// --- that omission is the point, not an oversight.

#[derive(Accounts)]
pub struct WithdrawDocket<'info> {
    #[account(mut)]
    pub filer: Signer<'info>,
    #[account(seeds = [b"bench"], bump = bench.bump)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"docket", docket.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump,
        has_one = filer
    )]
    pub docket: Account<'info, Docket>,
}

#[derive(Accounts)]
pub struct ForceCloseRound<'info> {
    /// Anyone. Present so the event can name who unwound the round, and to pay
    /// the fee -- not as an authorisation check.
    pub closer: Signer<'info>,
    /// CHECK: refund recipient, pinned to `docket.filer` by `has_one` below.
    #[account(mut)]
    pub filer: UncheckedAccount<'info>,
    #[account(seeds = [b"bench"], bump = bench.bump)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"docket", docket.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump,
        has_one = filer
    )]
    pub docket: Account<'info, Docket>,
    #[account(
        mut,
        seeds = [b"panel", docket.docket_id.to_le_bytes().as_ref(), &[docket.round]],
        bump = panel.bump
    )]
    pub panel: Account<'info, Panel>,
}

#[derive(Accounts)]
pub struct ForceCloseAppealRound<'info> {
    /// Anyone. See `ForceCloseRound::closer`.
    pub closer: Signer<'info>,
    /// CHECK: refund recipient, pinned to `appeal.appellant` by `has_one` below.
    #[account(mut)]
    pub appellant: UncheckedAccount<'info>,
    #[account(seeds = [b"bench"], bump = bench.bump)]
    pub bench: Account<'info, Bench>,
    #[account(
        mut,
        seeds = [b"docket", docket.docket_id.to_le_bytes().as_ref()],
        bump = docket.bump
    )]
    pub docket: Account<'info, Docket>,
    #[account(
        mut,
        seeds = [b"panel", docket.docket_id.to_le_bytes().as_ref(), &[docket.round]],
        bump = panel.bump
    )]
    pub panel: Account<'info, Panel>,
    #[account(
        mut,
        seeds = [b"appeal", docket.docket_id.to_le_bytes().as_ref(), &[docket.round]],
        bump = appeal.bump,
        has_one = appellant
    )]
    pub appeal: Account<'info, Appeal>,
}
