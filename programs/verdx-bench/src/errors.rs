use anchor_lang::prelude::*;

/// Every failure this program can produce is named here. A bare
/// `ProgramError::Custom(n)` on an explorer tells a reader nothing; a named
/// code tells them which rule they hit.
#[error_code]
pub enum BenchError {
    #[msg("Arithmetic overflow")]
    MathOverflow,

    // --- configuration ---
    #[msg("Panel size is outside the allowed range")]
    PanelSizeOutOfRange,
    #[msg("An appeal panel must be wider than the panel it re-examines")]
    AppealPanelNotWider,
    #[msg("Basis-point value exceeds 10000")]
    BpsOutOfRange,
    #[msg("Commit or reveal window is outside the allowed range")]
    PhaseWindowOutOfRange,
    #[msg("Dispute class tag is longer than the on-chain limit")]
    DisputeClassTooLong,
    #[msg("Deposit is below the bench minimum")]
    DepositBelowMinimum,
    #[msg("Treasury account does not match the one registered on the bench")]
    TreasuryMismatch,

    // --- docket lifecycle ---
    #[msg("Docket is not in a state that allows this action")]
    InvalidDocketStatus,
    #[msg("Round index does not match the docket's current round")]
    RoundMismatch,
    #[msg("This round is already closed")]
    RoundClosed,
    #[msg("This round is still open")]
    RoundStillOpen,
    #[msg("Appeal limit for this docket has been reached")]
    AppealLimitReached,
    #[msg("An appeal must be funded at the required multiple of the round it challenges")]
    AppealDepositTooSmall,

    // --- commit and reveal ---
    #[msg("Juror is not active on the bench")]
    JurorNotActive,
    #[msg("The panel for this round is already full")]
    PanelFull,
    #[msg("The commit window has closed")]
    CommitWindowClosed,
    #[msg("The commit window is still open; reveals start after it closes")]
    CommitWindowOpen,
    #[msg("The reveal window has closed")]
    RevealWindowClosed,
    #[msg("This opinion has already been revealed")]
    AlreadyRevealed,
    #[msg("This opinion has not been revealed")]
    NotRevealed,
    #[msg("This opinion has already been checked against the sealed outcome")]
    AlreadyMarked,
    #[msg("Revealed opinion does not match the published commitment")]
    CommitmentMismatch,
    #[msg("Revealed panel composition does not match the published commitment")]
    CompositionMismatch,
    #[msg("A claimant share may only be set on a Split verdict")]
    BpsOnNonSplitVerdict,
    #[msg("An Unadjudicable verdict must state why")]
    MissingUnadjudicableReason,
    #[msg("Only an Unadjudicable verdict carries a reason")]
    ReasonOnDecidedVerdict,
    #[msg("The tally has no room for another distinct outcome")]
    TallyFull,

    // --- sealing ---
    #[msg("Too few jurors revealed to carry a decision")]
    QuorumNotMet,
    #[msg("Quorum is still reachable; this round cannot be dismissed yet")]
    QuorumStillReachable,
    #[msg("No opinions were revealed for this round")]
    NoRevealedOpinions,
    #[msg("Opinion accounts must be supplied in ascending juror order, with no repeats")]
    OpinionsOutOfOrder,
    #[msg("Opinion account does not belong to this docket round")]
    ForeignOpinionAccount,
    #[msg("The supplied opinion accounts do not cover every revealed juror")]
    IncompleteOpinionSet,

    // --- settlement ---
    #[msg("This juror did not miss the reveal deadline")]
    NotAbsent,
    #[msg("This bond has already been settled")]
    BondAlreadySettled,
    #[msg("This reward has already been claimed")]
    RewardAlreadyClaimed,
    #[msg("The claim window has not closed yet")]
    ClaimWindowOpen,
    #[msg("Grace period is outside the allowed range")]
    GraceOutOfRange,
    #[msg("The grace period has not elapsed yet")]
    GracePeriodActive,
    #[msg("This escrow has already been swept")]
    AlreadySwept,
    #[msg("Escrow does not hold enough lamports for this transfer")]
    InsufficientEscrow,
    #[msg("Transfer would leave the account below its rent-exempt minimum")]
    RentReserveViolation,

    // --- appeals ---
    #[msg("This appeal has already been resolved")]
    AppealAlreadyResolved,
    #[msg("Prior ruling does not belong to the round under appeal")]
    PriorRulingMismatch,
}
