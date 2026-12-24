use nwscript::{NwScriptSource, nwscript};

fn main() {
    let values: Vec<NwScriptSource> = Vec::new();
    let _: NwScriptSource = nwscript! {
        $($values)+
    };
}
