use nwscript::prelude::*;

#[nwnrs_operation(
    family = Creature,
    domain = Ability,
    operation = GetBaseAbility,
    return = int,
    response(Option<i32>),
    missing = Zero
)]
struct UnsupportedMissingPolicy;

fn main() {}
