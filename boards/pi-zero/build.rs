//! Links each binary at its own address: the app with app.x, the loader with loader.x.

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    println!("cargo:rustc-link-search={manifest_dir}");
    println!("cargo:rustc-link-arg-bin=app=-Tapp.x");
    println!("cargo:rustc-link-arg-bin=loader=-Tloader.x");
    for script in ["app.x", "loader.x", "sections.x"] {
        println!("cargo:rerun-if-changed={script}");
    }
}
