//! "Add a repository": a new one (`git init`) or a clone, in the project's folder (beside it when it is
//! a repository itself), or one that is already on the disk (the folder picker). The project's own
//! folder never changes.

use egui::{Id, Key, Modal, RichText, TextEdit};
use protocol::Problem;
use protocol::add_repo::{NewRepo, clone_name, clone_url, valid_name};

use super::folder_picker::join;
use crate::shell::i18n::t;
use crate::shell::theme;
use crate::shell::widgets;
use crate::shell::world::ProjectId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    New,
    Clone,
}

/// What the user decided this frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Act {
    Cancel,
    /// One already on the disk: the folder picker.
    Browse,
    Add {
        folder: String,
        repo: NewRepo,
    },
}

pub struct AddRepo {
    pub project: ProjectId,
    mode: Mode,
    name: String,
    url: String,
    /// The request sent, until the agent answers.
    pub pending: Option<u64>,
    /// Why the last one failed.
    pub problem: Option<Problem>,
    /// The agent stopped before it answered.
    lost: bool,
    /// The field takes the keyboard at the next frame.
    fresh: bool,
}

impl AddRepo {
    pub fn new(project: ProjectId) -> Self {
        Self { project, mode: Mode::New, name: String::new(), url: String::new(), pending: None, problem: None, lost: false, fresh: true }
    }

    /// The request failed: said there, the field ready to try again.
    pub fn refused(&mut self, problem: Problem) {
        (self.pending, self.problem, self.fresh) = (None, Some(problem), true);
    }

    /// The agent stopped. Returns whether something was asked of it here.
    pub fn lost(&mut self) -> bool {
        self.lost = self.pending.take().is_some();
        self.fresh |= self.lost;
        self.lost
    }

    /// What the fields ask for, once they make sense.
    fn wanted(&self) -> Option<NewRepo> {
        match self.mode {
            Mode::New => Some(self.name.trim().to_string()).filter(|n| valid_name(n)).map(|name| NewRepo::Create { name }),
            Mode::Clone => {
                let url = clone_url(&self.url)?;
                let name = clone_name(&url)?;
                Some(NewRepo::Clone { url, name })
            }
        }
    }

    /// `place`: the folder it goes in (`None`: the agent has not told yet). Escape or a click outside:
    /// closed, and what was asked goes on.
    pub fn ui(&mut self, ctx: &egui::Context, group: &str, place: Option<&str>, problem: Option<&Problem>, too_old: bool) -> Option<Act> {
        let mut act = None;
        let modal = Modal::new(Id::unique("add-repo")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.label(widgets::strong((t().add_repo_title)(group), 16.0));
            ui.add_space(6.0);
            let busy = self.pending.is_some();
            ui.horizontal(|ui| {
                for (mode, text) in [(Mode::New, t().add_repo_new), (Mode::Clone, t().add_repo_clone)] {
                    if widgets::segment(ui, self.mode == mode, !busy, text).clicked() && self.mode != mode {
                        (self.mode, self.fresh, self.problem) = (mode, true, None);
                    }
                }
                if widgets::segment(ui, false, !busy, t().add_repo_browse).on_hover_text(t().add_repo_browse_hint).clicked() {
                    act = Some(Act::Browse);
                }
            });
            ui.add_space(6.0);
            let (text, hint, label) = match self.mode {
                Mode::New => (&mut self.name, t().add_repo_name_hint, t().add_repo_name),
                Mode::Clone => (&mut self.url, t().add_repo_url_hint, t().add_repo_url),
            };
            ui.label(RichText::new(label).color(theme::TEXT_DIM));
            let field = ui.add_enabled(!busy, TextEdit::singleline(text).id(Id::unique("add-repo-field")).desired_width(f32::INFINITY).hint_text(hint));
            let field = widgets::named(field, label);
            // Not while it is disabled: it would not take it.
            if !busy && std::mem::take(&mut self.fresh) {
                field.request_focus();
            }
            if field.changed() {
                (self.problem, self.lost) = (None, false);
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let wanted = self.wanted();
            // Where it goes, said before anything is written.
            let empty = match self.mode {
                Mode::New => self.name.trim().is_empty(),
                Mode::Clone => self.url.trim().is_empty(),
            };
            let says = match (&wanted, place) {
                _ if too_old => t().add_repo_too_old.to_string(),
                (_, None) => problem.map_or_else(|| t().waiting_for_agent.to_string(), |p| t().problem(p)),
                (Some(repo), Some(place)) => (t().add_repo_goes_to)(&widgets::visible_text(&join(place, repo.name()))),
                (None, Some(place)) if empty => (t().add_repo_goes_in)(&widgets::visible_text(place)),
                (None, _) if self.mode == Mode::New => t().add_repo_bad_name.to_string(),
                (None, _) => t().add_repo_bad_url.to_string(),
            };
            ui.add(egui::Label::new(RichText::new(says).color(theme::TEXT_DIM)).wrap());
            if let Some(problem) = &self.problem {
                widgets::warning(ui, t().problem(problem), theme::FAILED);
            }
            if self.lost {
                widgets::warning(ui, t().add_repo_lost, theme::WARNING);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ok = if self.mode == Mode::New { t().add_repo_create } else { t().add_repo_do_clone };
                let ready = wanted.is_some() && place.is_some() && !busy && !too_old;
                let clicked = ui.add_enabled(ready, widgets::primary(None, ok)).clicked();
                if (clicked || (enter && ready))
                    && let (Some(repo), Some(place)) = (wanted, place)
                {
                    act = Some(Act::Add { folder: place.to_string(), repo });
                }
                // Not ready: the field keeps the keyboard.
                self.fresh |= enter && !ready && !busy;
                if ui.button(if busy { t().close } else { t().cancel }).clicked() {
                    act = Some(Act::Cancel);
                }
                if busy {
                    ui.spinner();
                    ui.label(RichText::new(t().add_repo_working).color(theme::TEXT_DIM));
                }
            });
        });
        if modal.should_close() && act.is_none() {
            act = Some(Act::Cancel);
        }
        act
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fields_make_a_request_once_they_make_sense() {
        let mut d = AddRepo::new("p".into());
        assert_eq!(d.wanted(), None);
        d.name = " shop-site ".into();
        assert_eq!(d.wanted(), Some(NewRepo::Create { name: "shop-site".into() }));
        d.name = "../x".into();
        assert_eq!(d.wanted(), None);
        d.mode = Mode::Clone;
        d.url = "me/shop".into();
        let wanted = d.wanted().unwrap();
        assert_eq!(wanted, NewRepo::Clone { url: "https://github.com/me/shop.git".into(), name: "shop".into() });
        assert!(wanted.valid());
        d.url = "ext::id".into();
        assert_eq!(d.wanted(), None);
    }
}
