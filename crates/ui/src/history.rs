//! The undo history: every step, named, to jump back or forward to.

use audio3ditor_core::Change;
use egui::{Context, RichText};

use crate::i18n::tr;
use crate::{App, theme};

/// The name of a step that made `change`.
fn name(change: Change) -> &'static str {
    match change {
        Change::AddTrack => tr("Add Track"),
        Change::DeleteTrack => tr("Delete Track"),
        Change::ReorderTracks => tr("Reorder Tracks"),
        Change::AddClips => tr("Add Clips"),
        Change::DeleteClips => tr("Delete Clips"),
        Change::MoveClips => tr("Move Clips"),
        Change::EditNotes => tr("Edit Notes"),
        Change::EditClips => tr("Edit Clips"),
        Change::Freeze => tr("Freeze or Unfreeze"),
        Change::Instrument => tr("Change Instrument"),
        Change::Effects => tr("Change Effects"),
        Change::Automation => tr("Edit Automation"),
        Change::Mix => tr("Change Volume, Pan or Sends"),
        Change::TrackSettings => tr("Change Track"),
        Change::Buses => tr("Change Buses"),
        Change::Master => tr("Change Master"),
        Change::Tempo => tr("Change Tempo"),
        Change::TimeSignature => tr("Change Time Signature"),
        Change::Markers => tr("Edit Markers"),
        Change::Loop => tr("Change Loop"),
        Change::Metronome => tr("Change Metronome"),
        Change::Rename => tr("Rename Project"),
        Change::Other => tr("Edit"),
    }
}

/// The undo history window, while it is open: the project as opened, then each step, the latest
/// done one highlighted and those undone dimmed. Clicking one undoes or redoes up to it.
pub(crate) fn window(app: &mut App, ctx: &Context) {
    if !app.show_history {
        return;
    }
    let (steps, done) = app.session.history();
    let mut open = true;
    let mut go_to = None;
    egui::Window::new(tr("Undo History"))
        // The same window whatever the language.
        .id(egui::Id::new("Undo History window"))
        .open(&mut open)
        .default_size([240.0, 320.0])
        .resizable(true)
        .show(ctx, |ui| {
            ui.label(
                RichText::new(tr("Click a step to undo or redo up to it"))
                    .small()
                    .color(theme::TEXT_DIM),
            );
            ui.separator();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    let entries = std::iter::once(tr("Opened")).chain(steps.iter().map(|&c| name(c)));
                    for (i, label) in entries.enumerate() {
                        let mut text = RichText::new(format!("{i:>3}  {label}"));
                        if i > done {
                            text = text.color(theme::TEXT_DIM).italics();
                        }
                        let response = ui.selectable_label(i == done, text);
                        if response.clicked() && i != done {
                            go_to = Some(i);
                        }
                    }
                });
        });
    app.show_history &= open;
    if let Some(i) = go_to {
        app.go_to_step(i);
    }
}
