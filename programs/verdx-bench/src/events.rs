use anchor_lang::prelude::*;

use crate::state::{AppealOutcome, Outcome, UnadjudicableReason};

/// A dispute entered the docket.
#[event]
pub struct DocketFiled {
    pub docket_id: u64,
    pub filer: Pubkey,
    pub claimant: Pubkey,
    pub respondent: Pubkey,
    pub evidence_hash: [u8; 32],
    pub criteria_hash: [u8; 32],
    pub deposit_lamports: u64,
    pub filed_at: i64,
}

/// A hearing opened. Emitted before any model runs, and it carries the
/// operator's own pre-commitment to the panel composition.
#[event]
pub struct RoundOpened {
    pub docket_id: u64,
    pub round: u8,
    pub panel_size: u8,
    pub bench_revision: u32,
    pub composition_commitment: [u8; 32],
    pub commit_deadline: i64,
    pub reveal_deadline: i64,
}

#[event]
pub struct OpinionCommitted {
    pub docket_id: u64,
    pub round: u8,
    pub juror: Pubkey,
    pub commitment: [u8; 32],
    pub committed_at: i64,
}

#[event]
pub struct OpinionRevealed {
    pub docket_id: u64,
    pub round: u8,
    pub juror: Pubkey,
    pub outcome: Outcome,
    pub reason: Option<UnadjudicableReason>,
    pub rationale_hash: [u8; 32],
    pub model_fingerprint: [u8; 32],
    pub revealed_at: i64,
}

/// A ruling was sealed. The indexer builds the archive from this.
#[event]
pub struct RulingSealed {
    pub docket_id: u64,
    pub round: u8,
    pub outcome: Outcome,
    pub unadjudicable_reason: Option<UnadjudicableReason>,
    pub no_majority: bool,
    pub ruling_text_hash: [u8; 32],
    pub rationale_hash: [u8; 32],
    pub evidence_hash: [u8; 32],
    pub roster_hash: [u8; 32],
    pub panel_fingerprint: [u8; 32],
    pub bench_revision: u32,
    pub panel_size: u8,
    pub revealed_count: u8,
    pub dissent_count: u8,
    pub consensus_bps: u16,
    pub sealed_at: i64,
}

/// One minority opinion, emitted separately from the seal.
///
/// The dissent already lives in its `JurorOpinion` account; this event exists
/// so an indexer that follows logs rather than scanning accounts still records
/// every minority position without having to be told to go looking for it.
#[event]
pub struct DissentRecorded {
    pub docket_id: u64,
    pub round: u8,
    pub juror: Pubkey,
    pub outcome: Outcome,
    pub reason: Option<UnadjudicableReason>,
    pub rationale_hash: [u8; 32],
    pub model_fingerprint: [u8; 32],
    pub majority_outcome: Outcome,
}

#[event]
pub struct DocketDismissed {
    pub docket_id: u64,
    pub round: u8,
    pub revealed: u8,
    pub quorum: u8,
    pub refunded_lamports: u64,
}

/// A filer took back an unopened docket.
#[event]
pub struct DocketWithdrawn {
    pub docket_id: u64,
    pub filer: Pubkey,
    pub refunded_lamports: u64,
    pub withdrawn_at: i64,
}

/// A round nobody sealed was closed by a third party so the bonds could move.
///
/// Distinct from `DocketDismissed`: that one is the operator deciding a round
/// cannot proceed, this one is the operator having stopped answering.
#[event]
pub struct RoundForceClosed {
    pub docket_id: u64,
    pub round: u8,
    pub revealed: u8,
    pub quorum: u8,
    /// True when the round had the votes to be sealed and was abandoned anyway.
    pub was_sealable: bool,
    pub closed_by: Pubkey,
    pub refunded_lamports: u64,
    pub closed_at: i64,
}

#[event]
pub struct JurorSlashed {
    pub docket_id: u64,
    pub round: u8,
    pub juror: Pubkey,
    /// Strike number this slash was priced at.
    pub strike: u32,
    pub tier_bps: u64,
    pub slashed_lamports: u64,
    pub returned_lamports: u64,
}

#[event]
pub struct AppealFiled {
    pub docket_id: u64,
    pub round: u8,
    pub appellant: Pubkey,
    pub deposit_lamports: u64,
    pub prior_outcome: Outcome,
    pub filed_at: i64,
}

#[event]
pub struct AppealResolved {
    pub docket_id: u64,
    pub round: u8,
    pub outcome: AppealOutcome,
    pub heard: bool,
    pub reversed_outcome: bool,
    pub prior_outcome: Outcome,
    pub resulting_outcome: Option<Outcome>,
    pub decided_at: i64,
}

#[event]
pub struct BenchRevisionActivated {
    pub revision: u32,
    pub roster_hash: [u8; 32],
    pub prompt_template_hash: [u8; 32],
    pub panel_size: u8,
    pub activated_at: i64,
}
