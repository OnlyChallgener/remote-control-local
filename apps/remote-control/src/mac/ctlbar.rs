//! macOS: the host's "being controlled" capsule. The menu bar icon of the
//! lobby shows it instead; this keeps the shared API.

pub struct Bar;

/// Shows the bar for `name`; `on_click` disconnects. Nothing is shown on the Mac yet.
pub fn show(name: &str, on_click: impl Fn() + Send + 'static) -> Bar {
    let _ = (name, on_click);
    Bar
}
