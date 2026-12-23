use nwscript::prelude::*;

#[nwnrs_event(
    family = Creature,
    domain = "ability",
    event = "change",
    phases(Before, After),
    cancellable(Before)
)]
mod legacy_cancellable {
    pub struct Before;
    pub struct After;
}

fn main() {}
