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
    #[msg("Basis-point value exceeds 10000")]
    BpsOutOfRange,
    #[msg("Dispute class tag is longer than the on-chain limit")]
    DisputeClassTooLong,
    #[msg("Deposit is below the bench minimum")]
    DepositBelowMinimum,
    #[msg("A claimant share may only be set on a Split verdict")]
    BpsOnNonSplitVerdict,
    #[msg("An Unadjudicable verdict must state why")]
    MissingUnadjudicableReason,
    #[msg("Only an Unadjudicable verdict carries a reason")]
    ReasonOnDecidedVerdict,
}
