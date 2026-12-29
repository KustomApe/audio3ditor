//! Help ▸ Third-Party Licences: the page listing the licences of the libraries built into the app,
//! which scripts/bundle.nu puts in the bundle's Resources.

use crate::i18n::tr;
use std::path::PathBuf;

use crate::App;

pub const FILE: &str = "ThirdPartyLicenses.html";

/// Where the page is: in the app bundle, or for a build from source, in `target/` once
/// scripts/licenses.nu has made it.
fn find() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [dir.join("../Resources").join(FILE), dir.join("..").join(FILE)]
        .into_iter()
        .find(|p| p.is_file())
}

pub fn menu(app: &mut App, ui: &mut egui::Ui) {
    if ui.button(tr("Third-Party Licenses…")).clicked() {
        ui.close_menu();
        app.status = match find() {
            Some(page) => match std::process::Command::new("open").arg(&page).spawn() {
                Ok(_) => "Opened the third-party licences in your browser".into(),
                Err(e) => trf!("Couldn't open {display}: {e}", display = page.display(), e = e),
            },
            None => trf!(
                "{file} isn't in this build: run scripts/licenses.nu to make it",
                file = FILE
            ),
        };
    }
}
