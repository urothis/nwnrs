use nwscript::prelude::*;

#[nwnrs_operation(
    family = Creature,
    domain = Ability,
    operation = SetBaseAbility,
    return = void,
    invalid = Error
)]
struct UnsupportedInvalidPolicy;

fn main() {}
