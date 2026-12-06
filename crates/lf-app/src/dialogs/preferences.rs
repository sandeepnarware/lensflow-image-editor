//! File → Preferences: the catalogue folder (shown, with "Change…", which restarts the
//! library on another one), the frame cache's size, how carefully RAW photos are decoded for
//! Develop, the external editor (shown, with "Forget"), and where the log is. Each change is saved at once.

use crate::prefs::{DevelopQuality, Prefs};
use crate::theme;
use eframe::egui::{self, RichText};
use std::path::Path;

pub const TITLE: &str = "Preferences";
pub const CATALOGUE: &str = "Catalogue folder";
pub const CHANGE: &str = "Change…";
pub const NO_ROOT: &str = "None chosen yet.";
pub const CHANGE_NOTE: &str = "Changing it closes this catalogue and opens another. Your photos and edits stay where they are.";
pub const CACHE: &str = "Frame cache size (GB)";
pub const CACHE_NOTE: &str = "Decoded RAW photos are kept here so they open again quickly. A new size applies the next time the catalogue opens.";
pub const QUALITY: &str = "Develop quality";
pub const BEST: &str = "Best";
pub const FAST: &str = "Fast";
pub const QUALITY_NOTE: &str =
    "Fast opens RAW photos sooner, with a little less detail. Photos opened from now on use it.";
pub const EDITOR: &str = "External editor";
pub const NO_EDITOR: &str = "None chosen yet.";
pub const FORGET: &str = "Forget";
pub const EDITOR_NOTE: &str = "Edit in external editor (Ctrl+E) opens a TIFF copy in this application. Forget it to choose another the next time.";
pub const CLOUD: &str = "Cloud AI";
pub const CLOUD_OFF: &str = "Turn off cloud AI";
pub const CLOUD_NOTE: &str = "Cloud AI sends a rendered copy of the part being changed (never the RAW file) to LensFlow and uses your studio's AI credits. When it is off, only the AI tools that run on this computer are offered.";
pub const LOGS: &str = "Log folder";
pub const SHOW_LOGS: &str = "Show";

/// The smallest and largest frame cache offered, in GB.
pub const CACHE_GB: std::ops::RangeInclusive<u64> = 1..=64;

/// What the dialog shows besides the preferences.
pub struct PrefsView<'a> {
    pub root: Option<&'a Path>,
    /// Why "Change…" is off now, if it is.
    pub change_blocked: Option<&'static str>,
    pub log_dir: &'a Path,
}

/// What the user did in the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefsAction {
    Close,
    ChangeRoot,
    ShowLogs,
    /// A preference changed (save it).
    Changed,
}

/// The frame cache's size in whole GB (at least 1).
pub fn cache_gb(bytes: u64) -> u64 {
    (bytes >> 30).max(1)
}

/// Draws the dialog over `prefs`.
pub fn show(ctx: &egui::Context, prefs: &mut Prefs, view: &PrefsView) -> Option<PrefsAction> {
    let mut action = None;
    let _ = egui::Modal::new(egui::Id::unique("preferences")).show(ctx, |ui| {
        ui.set_width(480.0);
        ui.heading(TITLE);
        ui.add_space(12.0);

        ui.label(RichText::new(CATALOGUE).strong());
        ui.horizontal(|ui| {
            let shown = view
                .root
                .map_or_else(|| NO_ROOT.to_owned(), |p| p.display().to_string());
            ui.label(RichText::new(shown).color(theme::MUTED));
            let change = ui.add_enabled(view.change_blocked.is_none(), egui::Button::new(CHANGE));
            let change = match view.change_blocked {
                Some(reason) => change.on_disabled_hover_text(reason),
                None => change,
            };
            if change.clicked() {
                action = Some(PrefsAction::ChangeRoot);
            }
        });
        ui.label(RichText::new(CHANGE_NOTE).small());
        ui.add_space(12.0);

        let mut gb = cache_gb(prefs.frame_cache_bytes);
        let size = ui
            .horizontal(|ui| {
                let label = ui.label(RichText::new(CACHE).strong());
                ui.add(egui::DragValue::new(&mut gb).range(CACHE_GB))
                    .labelled_by(label.id)
            })
            .inner;
        if gb != cache_gb(prefs.frame_cache_bytes) {
            // Shown at once; saved when the drag or the typing ends.
            prefs.frame_cache_bytes = gb << 30;
        }
        let editing = size.dragged() || size.has_focus();
        if size.drag_stopped() || size.lost_focus() || (size.changed() && !editing) {
            action = Some(PrefsAction::Changed);
        }
        ui.label(RichText::new(CACHE_NOTE).small());
        ui.add_space(12.0);

        ui.label(RichText::new(QUALITY).strong());
        ui.horizontal(|ui| {
            for (value, label) in [(DevelopQuality::Best, BEST), (DevelopQuality::Fast, FAST)] {
                if ui.radio(prefs.develop_quality == value, label).clicked()
                    && prefs.develop_quality != value
                {
                    prefs.develop_quality = value;
                    action = Some(PrefsAction::Changed);
                }
            }
        });
        ui.label(RichText::new(QUALITY_NOTE).small());
        ui.add_space(12.0);

        ui.label(RichText::new(EDITOR).strong());
        ui.horizontal(|ui| {
            let shown = prefs
                .external_editor
                .as_ref()
                .map_or_else(|| NO_EDITOR.to_owned(), |p| p.display().to_string());
            ui.label(RichText::new(shown).color(theme::MUTED));
            if prefs.external_editor.is_some() && ui.button(FORGET).clicked() {
                prefs.external_editor = None;
                action = Some(PrefsAction::Changed);
            }
        });
        ui.label(RichText::new(EDITOR_NOTE).small());
        ui.add_space(12.0);

        ui.label(RichText::new(CLOUD).strong());
        if ui.checkbox(&mut prefs.cloud_ai_off, CLOUD_OFF).changed() {
            action = Some(PrefsAction::Changed);
        }
        ui.label(RichText::new(CLOUD_NOTE).small());
        ui.add_space(12.0);

        ui.label(RichText::new(LOGS).strong());
        ui.horizontal(|ui| {
            ui.label(RichText::new(view.log_dir.display().to_string()).color(theme::MUTED));
            if ui.button(SHOW_LOGS).clicked() {
                action = Some(PrefsAction::ShowLogs);
            }
        });
        ui.add_space(16.0);
        if ui.button("Close").clicked() {
            action = Some(PrefsAction::Close);
        }
    });
    // egui lets go of a field's focus on Esc before this runs: that Esc only cancelled the
    // typing, so it must not also close the dialog.
    let typing = egui::Id::unique("preferences-typing");
    let was_typing = ctx.data(|d| d.get_temp::<bool>(typing)).unwrap_or(false);
    let escape = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if action.is_none() && escape && !was_typing {
        action = Some(PrefsAction::Close);
    }
    let typing_now = ctx.egui_wants_keyboard_input();
    ctx.data_mut(|d| d.insert_temp(typing, typing_now));
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use std::path::PathBuf;

    struct State {
        prefs: Prefs,
        blocked: Option<&'static str>,
        actions: Vec<PrefsAction>,
    }

    fn harness(blocked: Option<&'static str>) -> Harness<'static, State> {
        let state = State {
            prefs: Prefs {
                catalogue_root: Some(PathBuf::from("photos-catalogue")),
                ..Prefs::default()
            },
            blocked,
            actions: Vec::new(),
        };
        Harness::builder().with_size([700.0, 700.0]).build_ui_state(
            |ui, s: &mut State| {
                let ctx = ui.ctx().clone();
                let root = s.prefs.catalogue_root.clone();
                let view = PrefsView {
                    root: root.as_deref(),
                    change_blocked: s.blocked,
                    log_dir: Path::new("logs-here"),
                };
                if let Some(a) = show(&ctx, &mut s.prefs, &view) {
                    s.actions.push(a);
                }
            },
            state,
        )
    }

    #[test]
    fn preferences_show_the_catalogue_and_change_quality() {
        let mut h = harness(None);
        h.run();
        h.get_by_label("photos-catalogue");
        h.get_by_label("logs-here");
        h.get_by_label(FAST).click();
        h.run();
        assert_eq!(h.state().prefs.develop_quality, DevelopQuality::Fast);
        assert_eq!(h.state().actions, [PrefsAction::Changed]);
        h.get_by_label(CHANGE).click();
        h.run();
        assert_eq!(h.state().actions.last(), Some(&PrefsAction::ChangeRoot));
        assert_eq!(cache_gb(4 << 30), 4);
        assert_eq!(cache_gb(0), 1);
    }

    #[test]
    fn the_cache_size_is_saved_once_when_the_drag_ends() {
        let mut h = harness(None);
        h.run();
        let start = h.get_by_role(Role::SpinButton).rect().center();
        h.drag_at(start);
        h.step();
        for i in 1..=5 {
            h.hover_at(start + egui::vec2(20.0 * i as f32, 0.0));
            h.step();
        }
        assert!(h.state().actions.is_empty(), "nothing saved while dragging");
        assert!(
            cache_gb(h.state().prefs.frame_cache_bytes) > 4,
            "the size follows"
        );
        h.drop_at(start + egui::vec2(100.0, 0.0));
        h.step();
        h.step();
        assert_eq!(h.state().actions, [PrefsAction::Changed]);
    }

    #[test]
    fn esc_while_typing_a_size_does_not_close_the_dialog() {
        let mut h = harness(None);
        h.run();
        let at = h.get_by_role(Role::SpinButton).rect().center();
        h.drag_at(at);
        h.step();
        h.drop_at(at);
        h.run();
        assert!(
            h.ctx.egui_wants_keyboard_input(),
            "typing in the size field"
        );
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(
            !h.state().actions.contains(&PrefsAction::Close),
            "Esc only left the field"
        );
        h.key_press(egui::Key::Escape);
        h.run();
        assert_eq!(h.state().actions.last(), Some(&PrefsAction::Close));
    }

    #[test]
    fn change_is_off_while_an_export_runs() {
        let mut h = harness(Some(
            "Wait for the export to finish, then change the catalogue folder.",
        ));
        h.run();
        h.get_by_label(CHANGE).click();
        h.run();
        assert!(h.state().actions.is_empty());
    }
}
