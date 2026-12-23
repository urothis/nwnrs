use nwscript::prelude::*;

type NwInt = i32;

#[nwnrs_operation(
    family = Event,
    domain = Testing,
    name = "NWNRS_InvalidDefault",
    dispatch = "Event.InvalidDefault",
    return = void
)]
struct InvalidDefault {
    #[nwnrs(default = "value + 1")]
    value: NwInt,
}

fn main() {}
