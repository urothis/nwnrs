use nwscript::prelude::*;

#[nwnrs_event(
    family = Creature,
    domain = "ability",
    event = "change",
    phases(Before, After),
    outcomes(Before = Observe, After = Observe)
)]
mod missing_payload {
    pub struct Before;
}

fn main() {}
