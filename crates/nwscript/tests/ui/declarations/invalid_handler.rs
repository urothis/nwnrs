use nwscript::prelude::*;

#[nwnrs_operation(
    family = Event,
    domain = Testing,
    name = "NWNRS_InvalidHandler",
    dispatch = "Event.InvalidHandler",
    handler = "not-a-rust-path",
    return = void
)]
struct InvalidHandler {}

fn main() {}
