//! Põe nome, versão e descrição nas propriedades do .exe e da .dll.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut r = winresource::WindowsResource::new();
        r.set("ProductName", "Umbu");
        r.set("FileDescription", "Umbu: banco de dados embarcado com SQL, documentos e grafos");
        r.set("LegalCopyright", "MIT ou Apache 2.0");
        r.set_language(0x0416); // português do Brasil
        r.compile().expect("recursos do Windows");
    }
}
