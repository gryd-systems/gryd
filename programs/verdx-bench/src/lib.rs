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
}
