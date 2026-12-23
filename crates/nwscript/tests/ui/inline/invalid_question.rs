use nwscript::{NwScriptSource, nwscript};

fn main() {
    let value = nwscript! { int value = 1; };
    let _: NwScriptSource = nwscript! {
        $($value)?
    };
}
