//! Demonstrates quote-style interpolation in the host-side `nwscript!` macro.

use std::io::{self, Write};

use nwscript::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Rust quote! spells repetition as `#(#values),*`. The host-side
    // nwscript! macro deliberately uses `$`: `$($values),*`.
    let handlers = [
        NwIdent::new("OnAcquire")?,
        NwIdent::new("OnEquip")?,
        NwIdent::new("OnUnequip")?,
    ];
    let priorities = [100_i32, 50_i32, 10_i32, -1_i32];
    let handler_steps = [
        vec![
            NwIdent::new("BeforeAcquire")?,
            NwIdent::new("AfterAcquire")?,
        ],
        vec![NwIdent::new("BeforeEquip")?, NwIdent::new("AfterEquip")?],
        vec![
            NwIdent::new("BeforeUnequip")?,
            NwIdent::new("AfterUnequip")?,
        ],
    ];
    let all_steps = [
        NwIdent::new("BeforeAcquire")?,
        NwIdent::new("AfterAcquire")?,
        NwIdent::new("BeforeEquip")?,
        NwIdent::new("AfterEquip")?,
        NwIdent::new("BeforeUnequip")?,
        NwIdent::new("AfterUnequip")?,
    ];

    let labels = [
        NwStringLiteral::new("acquire")?,
        NwStringLiteral::new("equip")?,
        NwStringLiteral::new("unequip")?,
    ];
    let summary = NwDocText::new("Generated event handlers.\nInputs remain borrowed.")?;
    let details = [
        NwDocText::new("Handlers and priorities are zipped.")?,
        NwDocText::new("Nested repetitions emit each handler's steps.")?,
    ];

    // A scalar fragment inside a repetition is reused for every iteration.
    let trace = nwscript! {
        TraceGeneratedHandler();
    };

    // `?` is deliberately restricted to Option<T>.
    let debug_hook = Some(nwscript! {
        DebugGeneratedHandlers();
    });

    // `+` is deliberately restricted to NwNonEmpty<T>, making the invariant
    // explicit before macro expansion.
    let required_checks = NwNonEmpty::try_from(vec![
        nwscript! { CheckRuntimeReady(); },
        nwscript! { CheckModuleLoaded(); },
    ])?;

    let source: NwScriptSource = nwscript! {
        /// $summary
        /// $($details)*
        /// The literal-dollar escape renders $$handler without interpolation.

        void TraceGeneratedHandler() {}
        void DebugGeneratedHandlers() {}
        void CheckRuntimeReady() {}
        void CheckModuleLoaded() {}

        $(void $all_steps() {})*

        // The three repeated collections zip to the shortest collection.
        // Each current $handler_steps value then drives the nested repetition.
        $(
            void $handlers()
            {
                int priority = $priorities;
                $trace
                $($handler_steps();)*
            }
        )*

        void ConfigureHandlers(string first, string second, string third) {}

        void main()
        {
            // A separator is emitted only between repeated values.
            ConfigureHandlers($($labels),*);

            $($debug_hook)?
            $($required_checks)+
        }
    };

    // Interpolation borrows its inputs. The extra priority also demonstrates
    // that zipped repetition stopped at the three handlers.
    assert_eq!(handlers.len(), 3);
    assert_eq!(priorities[3], -1);
    assert_eq!(handler_steps[0].len(), 2);
    assert!(!source.as_bytes().windows(2).any(|bytes| bytes == b"-1"));

    io::stdout().write_all(source.as_bytes())?;
    Ok(())
}
