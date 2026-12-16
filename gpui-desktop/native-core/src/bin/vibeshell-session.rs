//! CLI/stdio companion for one explicitly linked GPUI session.
fn main() -> anyhow::Result<()> {
    vibeshell_native_core::bridge::companion::run(&std::env::args().skip(1).collect::<Vec<_>>())
}
