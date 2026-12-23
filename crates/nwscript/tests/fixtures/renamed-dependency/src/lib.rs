use script::prelude::*;

pub fn generated(name: &NwIdent) -> NwScriptSource {
    nwscript! {
        void $name()
        {
        }
    }
}
