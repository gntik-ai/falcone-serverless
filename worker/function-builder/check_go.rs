//! Standalone trusted static checker, built with rustc in the image; no crates required.
#[path = "../src/adapters/compat_go.rs"]
mod compat_go;

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let source = std::fs::read_to_string(&args[1]).expect("source");
    let catalogue = std::fs::read_to_string(&args[2]).expect("catalogue");
    let mut standard_library: Vec<_> = catalogue.lines().collect();
    // One builder-owned package, supplied locally after checking the source. It never
    // resolves a tenant module or grants ambient network/file access.
    standard_library.push("falcone.local/go-profile/bindings");
    // Keep the qualification entry point linked as well: both paths share the rules.
    assert!(compat_go::check_tree(&[], None).supported());
    let verdict = compat_go::check_builder_source(&source, &standard_library);
    if let Some(d) = verdict.diagnostics().first() {
        println!("{}\t{}\t{}", d.code, d.line, d.construct);
    }
}
