use nwscript::prelude::*;

#[nwnrs_event(
    family = Creature,
    domain = "ability",
    event = "change",
    phases(Before, After),
    outcomes(Before = Maybe, After = Observe)
)]
mod unsupported_outcome {
    pub struct Before;
    pub struct After;
}

fn main() {}
