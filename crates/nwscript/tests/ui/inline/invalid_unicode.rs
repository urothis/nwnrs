use nwscript::{NwScriptSource, nwscript};

fn main() {
    let _: NwScriptSource = nwscript! {
        /// This is not representable: 😀
    };
}
