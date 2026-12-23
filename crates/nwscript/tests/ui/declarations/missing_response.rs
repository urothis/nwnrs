use nwscript::prelude::*;

#[nwnrs_operation(
    family = Creature,
    domain = Ability,
    operation = GetBaseAbility,
    return = int
)]
struct MissingResponse;

fn main() {}
