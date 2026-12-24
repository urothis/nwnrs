use nwscript::prelude::*;

#[nwnrs_event(
    family = Creature,
    domain = "ability",
    event = "change",
    phases(Before, After),
    outcomes(Before = Observe, Before = ContinueOrCancel, After = Observe)
)]
mod duplicate_outcome {
    pub struct Before;
    pub struct After;
}

fn main() {}
