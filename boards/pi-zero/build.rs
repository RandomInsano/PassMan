//! Links the app at the address the GPU firmware starts it from, with app.x.

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    println!("cargo:rustc-link-search={manifest_dir}");
    println!("cargo:rustc-link-arg-bin=app=-Tapp.x");
    for script in ["app.x", "sections.x"] {
        println!("cargo:rerun-if-changed={script}");
    }
}
