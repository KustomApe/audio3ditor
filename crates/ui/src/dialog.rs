//! Native file dialogs run in their own loop and block the frame that opens them, so egui never
//! sees the clicks and key presses they take. The menu bar is closed again after one, so no menu
//! is left open in a state that outside clicks and Esc no longer close.

use std::sync::atomic::{AtomicU64, Ordering};

use egui::menu::BarState;
use egui::{Context, Id};

static SHOWN: AtomicU64 = AtomicU64::new(0);

/// Runs a native dialog and notes that one was shown.
pub fn modal<T>(show: impl FnOnce() -> T) -> T {
    let result = show();
    SHOWN.fetch_add(1, Ordering::Relaxed);
    result
}

/// How many native dialogs have been shown.
pub fn shown() -> u64 {
    SHOWN.load(Ordering::Relaxed)
}

/// Closes whichever menu of the menu bar `bar` is open.
pub fn close_menus(ctx: &Context, bar: Id) {
    let mut state = BarState::load(ctx, bar);
    **state = None;
    state.store(ctx, bar);
}

/// Whether a menu of the menu bar `bar` is open.
pub fn menu_open(ctx: &Context, bar: Id) -> bool {
    BarState::load(ctx, bar).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, Pos2, RawInput, Rect, pos2, vec2};

    fn frame(ctx: &Context, events: Vec<Event>, bar: &mut Option<Id>, file: &mut Rect) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::menu::bar(ui, |ui| {
                    *bar = Some(ui.id());
                    *file = ui.menu_button("File", |ui| ui.label("Open")).response.rect;
                    ui.menu_button("Edit", |ui| ui.label("Undo"));
                });
            });
        });
    }

    fn click(at: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }

    #[test]
    fn closing_the_menus_closes_the_open_one() {
        let ctx = Context::default();
        let (mut bar, mut file) = (None, Rect::NOTHING);
        frame(&ctx, vec![], &mut bar, &mut file);
        let at = file.center();
        frame(
            &ctx,
            vec![Event::PointerMoved(at), click(at, true)],
            &mut bar,
            &mut file,
        );
        frame(&ctx, vec![click(at, false)], &mut bar, &mut file);
        let bar = bar.unwrap();
        assert!(menu_open(&ctx, bar), "a click on File opens it");

        close_menus(&ctx, bar);
        assert!(!menu_open(&ctx, bar));
        // Hovering another menu no longer opens it, as it does while one is open.
        let edit = pos2(file.right() + 20.0, at.y);
        let mut again = None;
        frame(&ctx, vec![Event::PointerMoved(edit)], &mut again, &mut file);
        assert!(!menu_open(&ctx, bar));
    }

    #[test]
    fn dialogs_are_counted() {
        let before = shown();
        assert_eq!(modal(|| 7), 7);
        assert!(shown() > before);
    }
}
