use nwscript::prelude::*;

#[nwnrs_event(
    family = Creature,
    family = Event,
    domain = "ability",
    event = "change",
    phases(Before)
)]
mod duplicate {
    pub struct Before;
}

fn main() {}
