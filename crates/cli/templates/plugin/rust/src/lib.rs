#[impasto::module(name = "ImpastoTemplate", specifier = "@plugins/template/native")]
struct Plugin;

#[impasto::export]
impl Plugin {
    pub fn greet() -> String {
        "Hello from template".into()
    }
}

pub fn register(registrar: &mut impasto::PluginRegistrar) {
    registrar.add(Plugin::plugin());
}
