use nwscript::prelude::*;

#[nwnrs_operation(
    family = Event,
    domain = Testing,
    name = "NWNRS_InvalidReturn",
    dispatch = "Event.InvalidReturn",
    return = UnsupportedReturn,
    response(i32)
)]
struct InvalidReturn {}

fn main() {}
