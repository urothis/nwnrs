use nwscript::prelude::*;

#[nwnrs_event(
    family = Creature,
    domain = "ability",
    event = "change",
    phases(Before, After)
)]
mod missing_outcomes {
    pub struct Before;
    pub struct After;
}

fn main() {}
