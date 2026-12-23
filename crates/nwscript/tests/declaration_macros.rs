#![cfg(feature = "inline")]
#![allow(dead_code)]
#![allow(missing_docs)]

use nwscript::{
    NwAcceptOrReject, NwContinueOrCancel, NwDirectResponse, NwEventDefinition, NwEventOutcome,
    NwEventOutcomeKind, NwEventPhase, NwObserve, NwOperationDefinition, prelude::*,
};

type NwObject = u32;
type NwInt = i32;

#[nwnrs_event(
    family = Creature,
    domain = Ability,
    event = Change,
    phases(Before, After),
    outcomes(Before = ContinueOrCancel, After = Observe),
    source(file = "families/creature.rs", line = 7, column = 1)
)]
mod ability_change {
    use super::{NwInt, NwObject};

    /// Values before the ability mutation.
    #[derive(Clone)]
    pub struct Before {
        /// Creature receiving the mutation.
        #[nwnrs(name = "target")]
        pub creature: NwObject,
        pub ability:  NwInt,
    }

    /// Values after the ability mutation.
    #[derive(Clone)]
    pub struct After {
        pub creature: NwObject,
        #[nwnrs(default = "0")]
        pub modifier: NwInt,
    }
}

#[nwnrs_event(
    family = Client,
    domain = Connection,
    event = Connect,
    phases(Before, After),
    outcomes(Before = AcceptOrReject, After = Observe)
)]
mod client_connect {
    use super::NwObject;

    #[derive(Clone)]
    pub struct Before {
        pub connection: NwObject,
    }

    #[derive(Clone)]
    pub struct After {
        pub connection: NwObject,
    }
}

#[nwnrs_operation(
    family = Creature,
    domain = Ability,
    name = "SetBaseAbility",
    dispatch = "Creature.ability.SetBaseAbility",
    return = void,
    source = "families/creature.rs"
)]
/// Set a creature's base ability.
struct SetBaseAbility {
    /// Creature receiving the mutation.
    creature: NwObject,
    #[nwnrs(name = "ability_id", default = "0")]
    ability:  NwInt,
}

#[test]
fn event_attribute_emits_a_typed_registry_descriptor() {
    let descriptor = &__NWNRS_EVENT_ability_change;
    assert_eq!(descriptor.module, "ability_change");
    assert_eq!(descriptor.family, "Creature");
    assert_eq!(descriptor.domain, "ability");
    assert_eq!(descriptor.name(), "ability.change");
    assert_eq!(descriptor.source.map(|source| source.line), Some(7));
    assert_eq!(descriptor.phases.len(), 2);

    let before = descriptor.phase("Before").expect("before phase");
    assert_eq!(before.outcome, NwEventOutcomeKind::ContinueOrCancel);
    assert!(before.outcome.accepts_skip());
    assert!(!before.outcome.accepts_string_result());
    assert_eq!(before.docs, "Values before the ability mutation.");
    assert_eq!(
        before.fields.first().map(|field| field.rust_name),
        Some("creature")
    );
    assert_eq!(
        before.fields.first().map(|field| field.nwscript_name),
        Some("target")
    );
    assert_eq!(
        before.fields.first().map(|field| field.rust_type),
        Some("NwObject")
    );
    assert_eq!(
        before.fields.first().map(|field| field.kind),
        Some(NwValueKind::Object)
    );
    assert_eq!(
        before.fields.first().map(|field| field.docs),
        Some("Creature receiving the mutation.")
    );

    let after = descriptor.phase("After").expect("after phase");
    assert_eq!(after.outcome, NwEventOutcomeKind::Observe);
    assert!(!after.outcome.accepts_skip());
    assert!(!after.outcome.accepts_string_result());
    assert_eq!(
        after.fields.get(1).and_then(|field| field.default),
        Some("0")
    );

    fn assert_event_contract<E, Before, After>()
    where
        E: NwEventDefinition<Before = Before, After = After>,
        Before: NwEventPhase<E, Outcome = NwContinueOrCancel>,
        After: NwEventPhase<E, Outcome = NwObserve>,
    {
    }
    assert_event_contract::<AbilityChange, ability_change::Before, ability_change::After>();
    assert_eq!(
        <NwContinueOrCancel as NwEventOutcome>::KIND,
        NwEventOutcomeKind::ContinueOrCancel
    );
    assert_eq!(
        <NwObserve as NwEventOutcome>::KIND,
        NwEventOutcomeKind::Observe
    );
}

#[test]
fn event_attribute_emits_accept_or_reject_outcomes() {
    let descriptor = &__NWNRS_EVENT_client_connect;
    let before = descriptor.phase("Before").expect("before phase");
    assert_eq!(before.outcome, NwEventOutcomeKind::AcceptOrReject);
    assert!(before.outcome.accepts_skip());
    assert!(before.outcome.accepts_string_result());

    fn assert_event_contract<E, Before, After>()
    where
        E: NwEventDefinition<Before = Before, After = After>,
        Before: NwEventPhase<E, Outcome = NwAcceptOrReject>,
        After: NwEventPhase<E, Outcome = NwObserve>,
    {
    }
    assert_event_contract::<ClientConnect, client_connect::Before, client_connect::After>();
}

#[test]
fn operation_attribute_emits_dispatch_and_parameter_metadata() {
    let descriptor = &__NWNRS_OPERATION_SetBaseAbility;
    assert_eq!(descriptor.rust_name, "SetBaseAbility");
    assert_eq!(descriptor.family, "Creature");
    assert_eq!(descriptor.name, "SetBaseAbility");
    assert_eq!(descriptor.dispatch, "Creature.ability.SetBaseAbility");
    assert_eq!(descriptor.return_type, "void");
    assert_eq!(descriptor.return_kind, NwValueKind::Void);
    assert_eq!(descriptor.docs, "Set a creature's base ability.");
    assert_eq!(
        descriptor.source.map(|source| source.file),
        Some("families/creature.rs")
    );
    assert_eq!(
        descriptor.fields.get(1).map(|field| field.nwscript_name),
        Some("ability_id")
    );
    assert_eq!(
        descriptor.fields.get(1).and_then(|field| field.default),
        Some("0")
    );
}

#[nwnrs_operation(
    family = Creature,
    domain = Ability,
    operation = GetBaseAbility,
    return = int,
    response(i32)
)]
struct DerivedOperation {
    creature: NwObject,
}

#[test]
fn typed_operation_identity_is_derived_without_handler_metadata() {
    let descriptor = &__NWNRS_OPERATION_DerivedOperation;
    assert_eq!(descriptor.name, "NWNRS_CreatureGetBaseAbility");
    assert_eq!(descriptor.dispatch, "Creature.ability.GetBaseAbility");
    assert_eq!(
        descriptor.fields.first().map(|field| field.kind),
        Some(NwValueKind::Object)
    );

    fn assert_operation_contract<O>()
    where
        O: NwOperationDefinition<Response = i32, ResponsePolicy = NwDirectResponse>,
    {
    }
    assert_operation_contract::<DerivedOperation>();
}
