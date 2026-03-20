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

    // --- docket lifecycle ---
    #[msg("Docket is not in a state that allows this action")]
    InvalidDocketStatus,
    #[msg("Round index does not match the docket's current round")]
    RoundMismatch,
    #[msg("This round is already closed")]
    RoundClosed,

    // --- commit and reveal ---
    #[msg("Juror is not active on the bench")]
    JurorNotActive,
    #[msg("The panel for this round is already full")]
    PanelFull,
    #[msg("The commit window has closed")]
    CommitWindowClosed,
    #[msg("A claimant share may only be set on a Split verdict")]
    BpsOnNonSplitVerdict,
    #[msg("An Unadjudicable verdict must state why")]
    MissingUnadjudicableReason,
    #[msg("Only an Unadjudicable verdict carries a reason")]
    ReasonOnDecidedVerdict,
    #[msg("The tally has no room for another distinct outcome")]
    TallyFull,
}
