use anchor_lang::prelude::*;

use crate::errors::BenchError;

// ---------------------------------------------------------------------------
// Bounds
// ---------------------------------------------------------------------------

/// Smallest panel that can produce a minority at all. A panel of one has no
/// dissent to record and nothing to disagree with, which defeats the point.
pub const MIN_PANEL_SIZE: u8 = 3;

/// Largest panel. Every `Vec` on chain is sized against this, and it is the
/// cap on how many opinion accounts `seal_ruling` walks in one transaction.
pub const MAX_PANEL_SIZE: u8 = 9;

/// A ruling can be re-examined twice. Unlimited appeals would let a funded
/// party grind until a panel drifts their way, which is the failure mode
/// appeals exist to prevent.
pub const MAX_APPEAL_ROUNDS: u8 = 2;

/// Basis points denominator. Every ratio on chain is an integer in this unit;
/// there is no floating point in a Solana program.
pub const BPS_DENOMINATOR: u64 = 10_000;

/// Longest dispute-class tag. Matches `dockets.dispute_class` in the archive.
pub const MAX_DISPUTE_CLASS_LEN: usize = 32;

/// An appeal must be funded at this multiple of the round it challenges.
pub const APPEAL_DEPOSIT_MULTIPLIER: u64 = 2;

/// Commit and reveal windows, in seconds. The lower bound stops an operator
/// from opening a window nobody can physically answer; the upper bound stops a
/// docket from being parked open forever with the filer's deposit inside.
pub const MIN_PHASE_WINDOW: i64 = 5;
pub const MAX_PHASE_WINDOW: i64 = 7 * 24 * 60 * 60;

/// How long a juror has to pull their reward before the operator may sweep the
/// remainder to the treasury. Without a bound the escrow is stranded forever.
pub const REWARD_CLAIM_WINDOW: i64 = 30 * 24 * 60 * 60;

/// Bounds on the two grace periods the bench configures. They are policy, not
/// protocol: the floor only rules out a zero-length grace (which would make the
/// escape hatches instant and let anyone cancel a round the operator is about
/// to seal), and the ceiling rules out a grace so long that the hatch may as
/// well not exist.
pub const MIN_GRACE: i64 = 5;
pub const MAX_GRACE: i64 = 30 * 24 * 60 * 60;

/// Slash schedule, in basis points of the juror bond, indexed by strike count.
/// Tiered on purpose: a first-offence total burn punishes an outage exactly as
/// hard as sustained absence, and a juror who fears losing everything for one
/// missed reveal is a juror who stops filing honest minority opinions. The last
/// tier repeats for every further strike and is deliberately below 100%.
pub const SLASH_TIER_BPS: [u64; 3] = [1_000, 2_500, 5_000];

/// Domain tags. Prefixed into every hash so a preimage built for one purpose
/// can never be replayed as the other.
pub const OPINION_DOMAIN: &[u8] = b"verdx:opinion:v1";
pub const COMPOSITION_DOMAIN: &[u8] = b"verdx:composition:v1";

// ---------------------------------------------------------------------------
// Vocabulary
// ---------------------------------------------------------------------------

/// Lifecycle of a docket.
///
/// `Filed -> UnderReview -> Sealed`, and an appeal re-enters through
/// `Sealed -> Appealed -> UnderReview -> Sealed`. `Dismissed` is the terminal
/// branch for a case no panel ever decided -- it is deliberately not a verdict,
/// because a case nobody ruled on and a case ruled a draw are different facts.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub enum DocketStatus {
    Filed,
    UnderReview,
    Sealed,
    Appealed,
    Dismissed,
}

/// The four labels a panel can produce. Adding a fifth is a program change and
/// an archive migration, never a client-side convention.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub enum VerdictKind {
    ForClaimant,
    ForRespondent,
    Split,
    Unadjudicable,
}

impl VerdictKind {
    /// Stable wire tag used inside commitment preimages.
    ///
    /// Written out rather than derived from declaration order: `as u8` would
    /// silently renumber every label if someone reordered the enum, and every
    /// commitment ever published would stop verifying against its own reveal.
    pub fn tag(self) -> u8 {
        match self {
            VerdictKind::ForClaimant => 1,
            VerdictKind::ForRespondent => 2,
            VerdictKind::Split => 3,
            VerdictKind::Unadjudicable => 4,
        }
    }
}

/// Why a panel declined to decide.
///
/// Recorded as its own outcome instead of being rounded into a win for
/// whichever side happens to be closer. A rising share of these is
/// information about the disputes arriving, not noise to be smoothed away.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub enum UnadjudicableReason {
    InsufficientEvidence,
    AmbiguousStandard,
    OutOfScope,
}

impl UnadjudicableReason {
    /// Wire tag, 1-based so that `0` can mean "no reason, this is not an
    /// unadjudicable verdict" inside a preimage.
    pub fn tag(self) -> u8 {
        match self {
            UnadjudicableReason::InsufficientEvidence => 1,
            UnadjudicableReason::AmbiguousStandard => 2,
            UnadjudicableReason::OutOfScope => 3,
        }
    }

    pub fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(UnadjudicableReason::InsufficientEvidence),
            1 => Some(UnadjudicableReason::AmbiguousStandard),
            2 => Some(UnadjudicableReason::OutOfScope),
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        match self {
            UnadjudicableReason::InsufficientEvidence => 0,
            UnadjudicableReason::AmbiguousStandard => 1,
            UnadjudicableReason::OutOfScope => 2,
        }
    }
}

/// How one appeal round ended.
///
/// `Affirmed` / `Modified` / `Reversed` mean a wider panel actually
/// re-examined the ruling. `DismissedUnheard` and `Withdrawn` mean it did not,
/// and those two stay out of the reversal denominator: counting them would
/// drive the published reversal rate down without any ruling having been
/// looked at a second time.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub enum AppealOutcome {
    Affirmed,
    Modified,
    Reversed,
    DismissedUnheard,
    Withdrawn,
}

impl AppealOutcome {
    /// True when a wider panel actually re-examined the ruling. This is the
    /// definition of the reversal-rate denominator.
    pub fn was_heard(self) -> bool {
        matches!(
            self,
            AppealOutcome::Affirmed | AppealOutcome::Modified | AppealOutcome::Reversed
        )
    }
}

/// An outcome value: the label plus, for a split, its division.
///
/// Two splits with different shares are two different outcomes, which is why
/// the share travels with the label instead of being folded into it. Equality
/// on this struct is the reversal test.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub struct Outcome {
    pub kind: VerdictKind,
    /// Claimant's share in basis points. Meaningful only on `Split`; forced to
    /// zero on every other label so a junk value cannot split one tally bucket
    /// into two and manufacture a hung panel.
    pub claimant_bps: u16,
}

impl Outcome {
    pub fn new(kind: VerdictKind, claimant_bps: u16) -> Self {
        Self {
            kind,
            claimant_bps: if matches!(kind, VerdictKind::Split) {
                claimant_bps
            } else {
                0
            },
        }
    }

    pub fn unadjudicable() -> Self {
        Self {
            kind: VerdictKind::Unadjudicable,
            claimant_bps: 0,
        }
    }

    /// Reject an outcome that cannot exist, before it is ever tallied.
    pub fn validate(&self, reason: Option<UnadjudicableReason>) -> Result<()> {
        match self.kind {
            VerdictKind::Split => {
                require!(
                    u64::from(self.claimant_bps) <= BPS_DENOMINATOR,
                    BenchError::BpsOutOfRange
                );
                require!(reason.is_none(), BenchError::ReasonOnDecidedVerdict);
            }
            VerdictKind::Unadjudicable => {
                require!(self.claimant_bps == 0, BenchError::BpsOnNonSplitVerdict);
                // An unadjudicable verdict with no reason is a shrug. The whole
                // value of this label is that it says why.
                require!(reason.is_some(), BenchError::MissingUnadjudicableReason);
            }
            _ => {
                require!(self.claimant_bps == 0, BenchError::BpsOnNonSplitVerdict);
                require!(reason.is_none(), BenchError::ReasonOnDecidedVerdict);
            }
        }
        Ok(())
    }
}

/// One bucket of the running vote count for a round.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, PartialEq, Eq, Debug, InitSpace)]
pub struct OutcomeTally {
    pub outcome: Outcome,
    pub votes: u8,
}

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

/// The bench: global authority, treasury sink, the monotonic case counter, and
/// the aggregate honesty counters.
///
/// The counters live here so published figures are read off chain state rather
/// than hardcoded into a page. `total_sealed` counts cases; `total_opinions`
/// and `total_dissenting_opinions` count individual votes. Those are different
/// denominators measuring different things and must never be merged.
#[account]
#[derive(InitSpace)]
pub struct Bench {
    pub authority: Pubkey,
    pub treasury: Pubkey,
    pub docket_counter: u64,
    /// Cases sealed, counted once per docket. An appeal re-seals the same case
    /// and does not increment this -- otherwise appealed cases would be
    /// over-weighted in every rate that divides by it.
    pub total_sealed: u64,
    /// Individual juror opinions folded into a seal, all rounds.
    pub total_opinions: u64,
    /// Of those, the ones outside the majority. Vote-unit minority rate.
    pub total_dissenting_opinions: u64,
    /// Cases where the panel was not unanimous. Case-unit dissent rate.
    pub total_dissenting_cases: u64,
    pub total_appeals_heard: u64,
    pub total_appeals_reversed: u64,
    pub current_revision: u32,
    pub default_panel_size: u8,
    pub min_deposit_lamports: u64,
    pub juror_bond_lamports: u64,
    /// Share of a round's deposit that funds juror rewards. The remainder is
    /// the treasury cut.
    pub juror_reward_bps: u16,
    /// How long a filed docket must sit unopened before its filer may take the
    /// deposit back. Gives the operator a fair window to seat a panel without
    /// letting an ignored docket hold the money forever.
    pub filed_withdraw_grace: i64,
    /// How long past a round's reveal deadline before anyone may force it
    /// closed. Long enough that an operator who intended to seal has plainly
    /// stopped, because a force close destroys a round that could still have
    /// been sealed.
    pub force_close_grace: i64,
    pub bump: u8,
}

/// One composition of the panel.
///
/// Panel composition is a procedurally significant choice, not an
/// implementation detail: the same procedure run by different models produces
/// materially different outcomes. Every change gets a revision number in the
/// same style as a case number, so a ruling can always be read against the
/// panel that produced it. A revision is never edited -- a change mints the
/// next one, and the revision in force is `Bench::current_revision`.
#[account]
#[derive(InitSpace)]
pub struct BenchRevision {
    pub revision: u32,
    /// Hash of the model roster: ids and versions, in panel order.
    pub roster_hash: [u8; 32],
    pub prompt_template_hash: [u8; 32],
    pub panel_size: u8,
    /// Hash of the human-readable note explaining why the roster changed.
    pub note_hash: [u8; 32],
    pub activated_at: i64,
    pub bump: u8,
}

/// A model seated on the bench.
///
/// `dissents` is kept per juror on purpose: a single model holding most of the
/// minority opinions is not a sensitive model, it is a differently aligned one,
/// and that is a signal to reconsider the roster. An aggregate rate hides it.
#[account]
#[derive(InitSpace)]
pub struct Juror {
    pub juror: Pubkey,
    pub model_id_hash: [u8; 32],
    /// Hash of the reading this juror is instructed to apply.
    pub lens_hash: [u8; 32],
    pub active: bool,
    pub commits: u32,
    pub reveals: u32,
    /// Missed reveals. Drives the slash tier and never decreases.
    pub strikes: u32,
    pub dissents: u32,
    pub slashed_lamports: u64,
    pub bump: u8,
}

/// A filed dispute.
///
/// `evidence_hash` and `criteria_hash` are written once at filing and there is
/// no instruction anywhere in this program that rewrites them. Swapping
/// evidence after seeing how a panel leans therefore has no code path, which
/// is a stronger guarantee than a rule saying not to.
#[account]
#[derive(InitSpace)]
pub struct Docket {
    pub docket_id: u64,
    pub filer: Pubkey,
    pub claimant: Pubkey,
    pub respondent: Pubkey,
    pub evidence_hash: [u8; 32],
    pub criteria_hash: [u8; 32],
    #[max_len(MAX_DISPUTE_CLASS_LEN)]
    pub dispute_class: String,
    /// Everything escrowed against this case across all rounds.
    pub deposit_lamports: u64,
    /// Escrow not yet assigned to a round. `open_round` moves this into the
    /// round's reward budget, so an appeal deposit funds the appeal panel and
    /// cannot be paid out twice.
    pub unbudgeted_lamports: u64,
    pub status: DocketStatus,
    /// Current round. 0 is the original hearing; 1 and up are appeals.
    pub round: u8,
    /// Round whose ruling is in force. Differs from `round` while an appeal is
    /// open, and stays put when an appeal is dismissed unheard -- the ruling
    /// under appeal survives a hearing that never happened.
    pub sealed_round: u8,
    pub appeal_count: u8,
    /// Size of the most recently opened panel. An appeal panel must be wider.
    pub last_panel_size: u8,
    pub filed_at: i64,
    pub sealed_at: i64,
    pub bump: u8,
}

/// One hearing of one docket: the commit-reveal window and the running tally.
///
/// `composition_commitment` is the operator's own pre-commitment. The roster,
/// prompt template and a salt are hashed and published here *before* any model
/// is called, and the preimage is revealed at seal time. Running a panel,
/// reading the result, and then choosing a favourable composition is therefore
/// not merely against policy -- it fails a hash check.
#[account]
#[derive(InitSpace)]
pub struct Panel {
    pub docket_id: u64,
    pub round: u8,
    pub bench_revision: u32,
    pub panel_size: u8,
    pub committed: u8,
    pub revealed: u8,
    pub commit_deadline: i64,
    pub reveal_deadline: i64,
    pub composition_commitment: [u8; 32],
    /// Escrow assigned to this round, from which juror rewards are paid.
    pub reward_budget: u64,
    pub opened_at: i64,
    /// Votes grouped by outcome value. Bounded by the panel cap, so it can
    /// never grow past its allocated space.
    #[max_len(MAX_PANEL_SIZE)]
    pub tally: Vec<OutcomeTally>,
    /// Reasons given by jurors who voted `Unadjudicable`, indexed by
    /// `UnadjudicableReason::index`.
    pub reason_tally: [u8; 3],
    /// Running hash over every revealed model fingerprint, in reveal order.
    /// Accumulated as reveals arrive so sealing needs no extra accounts, and
    /// the reveal events carry the order a verifier replays.
    pub fingerprint_chain: [u8; 32],
    /// Set by `seal_ruling` or by either dismissal path. A closed round accepts
    /// no further commits, reveals or seals.
    pub closed: bool,
    pub bump: u8,
}

impl Panel {
    /// Smallest number of reveals that can carry a decision: a strict majority
    /// of the seated panel. Below this the round is not decided by a thin
    /// margin, it is not decided at all.
    pub fn quorum(&self) -> u8 {
        self.panel_size / 2 + 1
    }

    /// Add one vote to its bucket, creating the bucket if this outcome is new.
    pub fn record_vote(&mut self, outcome: Outcome) -> Result<()> {
        for entry in self.tally.iter_mut() {
            if entry.outcome == outcome {
                entry.votes = entry.votes.checked_add(1).ok_or(BenchError::MathOverflow)?;
                return Ok(());
            }
        }
        require!(
            self.tally.len() < MAX_PANEL_SIZE as usize,
            BenchError::TallyFull
        );
        self.tally.push(OutcomeTally { outcome, votes: 1 });
        Ok(())
    }
}

/// One panel member's opinion on one round.
///
/// This account is created at commit time and is never closed. Losing opinions
/// stay on chain with their own rationale hash and model fingerprint: keeping
/// the minority rather than discarding it is the point of the archive, because
/// a panel that never disagrees is not a panel that is right, it is a panel
/// whose members are not separate.
///
/// `model_fingerprint` is a statistical attribution record, not a
/// cryptographic proof of origin. It is committed because roster drift is worth
/// auditing, not because it proves which model wrote the text.
#[account]
#[derive(InitSpace)]
pub struct JurorOpinion {
    pub docket_id: u64,
    pub round: u8,
    pub juror: Pubkey,
    pub commitment: [u8; 32],
    pub committed_at: i64,
    pub bond_lamports: u64,
    pub revealed: bool,
    pub revealed_at: i64,
    pub outcome: Outcome,
    pub reason: Option<UnadjudicableReason>,
    pub rationale_hash: [u8; 32],
    pub model_fingerprint: [u8; 32],
    /// Set by `mark_dissent` once the round is sealed. The program compares
    /// this opinion to the sealed outcome itself; no caller asserts it.
    pub is_dissent: bool,
    /// Whether `is_dissent` has been computed. Distinguishes "not a dissent"
    /// from "not yet checked", which are the same `false` otherwise.
    pub dissent_marked: bool,
    pub slashed: bool,
    /// Bond returned or forfeited.
    pub bond_settled: bool,
    /// Reward pulled.
    pub reward_claimed: bool,
    pub bump: u8,
}

/// A sealed decision on one round of one docket.
///
/// One `Ruling` per round, and nothing in this program mutates the verdict
/// fields after creation. A correction is a new round through the appeal path,
/// which leaves the original ruling standing and readable beside it. That is
/// the whole reason there is no `amend_ruling` instruction.
#[account]
#[derive(InitSpace)]
pub struct Ruling {
    pub docket_id: u64,
    pub round: u8,
    pub verdict_kind: VerdictKind,
    pub claimant_bps: u16,
    pub unadjudicable_reason: Option<UnadjudicableReason>,
    /// True when the label is `Unadjudicable` because the panel did not
    /// converge, rather than because the panel decided the case could not be
    /// judged. Two very different facts that share one label, kept apart.
    pub no_majority: bool,
    pub ruling_text_hash: [u8; 32],
    pub rationale_hash: [u8; 32],
    /// Copied from the docket at seal time. A reader holding only this account
    /// can still check the evidence bundle it was decided on.
    pub evidence_hash: [u8; 32],
    pub criteria_hash: [u8; 32],
    /// Revealed preimage components of the panel's pre-commitment.
    pub roster_hash: [u8; 32],
    pub prompt_template_hash: [u8; 32],
    /// Hash over every revealed juror fingerprint, in ascending juror order.
    pub panel_fingerprint: [u8; 32],
    pub bench_revision: u32,
    pub panel_size: u8,
    pub revealed_count: u8,
    pub dissent_count: u8,
    /// Majority share of the revealed panel, in basis points, floored.
    pub consensus_bps: u16,
    pub reward_per_juror: u64,
    pub rewards_claimed: u8,
    pub residue_swept: bool,
    pub sealed_at: i64,
    pub sealed_by: Pubkey,
    pub bump: u8,
}

/// One appeal round on a docket.
///
/// `heard` is stored, not derived at read time. It is the denominator of the
/// reversal rate, and an appeal dismissed for want of a quorum must never
/// enter that denominator.
#[account]
#[derive(InitSpace)]
pub struct Appeal {
    pub docket_id: u64,
    /// The round this appeal opens. 1-based.
    pub round: u8,
    pub appellant: Pubkey,
    pub deposit_lamports: u64,
    /// `None` until the round resolves.
    pub outcome: Option<AppealOutcome>,
    pub heard: bool,
    /// True only when the outcome value changed. A reworded rationale is
    /// `Modified`, never `Reversed`.
    pub reversed_outcome: bool,
    pub prior_outcome: Outcome,
    pub resulting_outcome: Option<Outcome>,
    pub panel_size: u8,
    pub bench_revision: u32,
    pub filed_at: i64,
    pub decided_at: i64,
    pub bump: u8,
}
