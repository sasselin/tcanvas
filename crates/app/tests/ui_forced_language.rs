//! Headless UI test with `TCANVAS_LANG` set. Its own test binary with a single test: the variable is
//! set for this process only, before anything reads it, and no other test sees it.

use egui::Vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use tcanvas::features::agent_link::AgentMode;
use tcanvas::features::settings::{Language, Section, Settings};
use tcanvas::features::terminal_card::Launcher;
use tcanvas::shell::event::Event;
use tcanvas::shell::i18n::{self, Lang};
use tcanvas::{App, Config};

fn harness_in(dir: &std::path::Path, lang: Lang) -> Harness<'static, App> {
    i18n::set(lang);
    let dir = dir.to_path_buf();
    Harness::builder()
        .with_size(Vec2::new(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_eframe(move |cc| App::new(&cc.egui_ctx, Config { launcher: Launcher::Disabled, agent: AgentMode::Disabled, config_dir: dir, os_toasts: false, update_check: false }))
}

fn steps(h: &mut Harness<'_, App>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

/// French forced, English saved and English on the test's thread: French shows, the list says so
/// and cannot be changed, and the saved choice is kept for when the variable is gone.
#[test]
fn the_forced_language_wins_over_the_saved_one_and_locks_the_list() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    // SAFETY: the only test of this binary, before anything else runs or reads the environment.
    unsafe { std::env::set_var("TCANVAS_LANG", "fr") };
    let dir = std::env::temp_dir().join(format!("tcanvas-ui-forced-language-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("layout.json"), r#"{"version":3,"cards":[],"projects":[],"wires":[],"settings":{"language":"en"}}"#).unwrap();
    let mut h = harness_in(&dir, Lang::En);
    steps(&mut h, 2);
    assert_eq!(i18n::lang(), Lang::Fr, "the variable wins over the saved choice");
    assert_eq!(h.state().world.settings.language, Language::En, "the saved choice is kept");
    h.get_by_label("Réglages").click();
    steps(&mut h, 3);
    let list = h.get_all_by_role(Role::ComboBox).find(|n| n.value().as_deref() == Some("Français")).expect("the list shows the forced language");
    assert!(list.accesskit_node().is_disabled(), "it cannot be changed");
    h.get_by_label("Imposée par la variable d'environnement TCANVAS_LANG.");
    // A choice made anyway (another window, a hand edit) is saved, but the variable still wins.
    let settings = h.state().world.settings;
    h.state_mut().dispatch(vec![Event::SetSettings(Settings { language: Language::System, ..settings })]);
    steps(&mut h, 3);
    assert_eq!((i18n::lang(), h.state().world.settings.language), (Lang::Fr, Language::System));
    h.state_mut().dispatch(vec![Event::OpenSettings(Section::Layout)]);
    steps(&mut h, 3);
    assert_eq!(h.get_all_by_label("Disposition").count(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}
