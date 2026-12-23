//! Product panic policy.

/// Installs the product panic hook.
///
/// The previous hook writes Rust's standard panic report before the process
/// terminates with `SIGABRT`.
pub fn install_abort_hook() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        std::process::abort();
    }));
}
