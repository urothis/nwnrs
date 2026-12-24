use nwscript::{NwScriptSource, nwscript};

fn main() {
    let value = String::from("raw source");
    let _: NwScriptSource = nwscript! {
        $value
    };
}
