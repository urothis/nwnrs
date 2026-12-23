use nwscript::{NwScriptSource, nwscript};

fn main() {
    let _: NwScriptSource = nwscript! {
        int value = $;
    };
}
