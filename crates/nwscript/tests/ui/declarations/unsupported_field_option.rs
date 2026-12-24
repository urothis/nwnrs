use nwscript::prelude::*;

type NwInt = i32;

#[nwnrs_operation(
    family = Event,
    domain = Testing,
    name = "NWNRS_InvalidField",
    dispatch = "Event.InvalidField",
    return = void
)]
struct InvalidField {
    #[nwnrs(unknown = "value")]
    value: NwInt,
}

fn main() {}
