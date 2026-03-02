use anchor_lang::prelude::*;
#[event]
pub struct BenchRevisionActivated {
    pub revision: u32,
    pub roster_hash: [u8; 32],
    pub prompt_template_hash: [u8; 32],
    pub panel_size: u8,
    pub activated_at: i64,
}
