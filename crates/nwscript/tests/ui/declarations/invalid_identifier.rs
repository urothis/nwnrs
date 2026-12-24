use nwscript::prelude::*;

#[nwnrs_operation(
    family = Event,
    domain = Testing,
    name = "not a function",
    dispatch = "Event.InvalidIdentifier",
    return = void
)]
struct InvalidIdentifier {}

fn main() {}
