use nwscript::prelude::*;

#[nwnrs_event(
    family = Creature,
    domain = "ability",
    event = "change",
    phases(Before, After),
    outcomes(Before = Observe)
)]
mod missing_phase_outcome {
    pub struct Before;
    pub struct After;
}

fn main() {}
