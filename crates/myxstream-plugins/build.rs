//! Make Cargo's build target available for the `OpenAction` `CodePaths` lookup.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let Ok(target) = std::env::var("TARGET") else {
        std::process::exit(1);
    };
    println!("cargo::rustc-env=MYXSTREAM_PLUGIN_TARGET={target}");
}
