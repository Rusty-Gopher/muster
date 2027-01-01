use super::*;

impl State {
    pub(super) fn run(&mut self, action: Action, spawn: Spawn, fx: &mut Vec<Effect>) {
        let wi = self.ws;
        let Some((count, active)) = self.workspaces.get(wi).map(|w| (w.tabs.len(), w.active))
        else {
            return;
        };
        let area = self.area();
        let step = |t: &Tab, by: usize| {
            t.panes
                .iter()
                .position(|p| p.id == t.focus)
                .map(|i| t.panes[(i + by) % t.panes.len()].id)
        };
        match action {
            Action::Detach => fx.push(Effect::Detach),
            Action::ThemePicker => self.ui = Ui::ThemePicker(self.config.preset),
            Action::ReloadConfig => fx.push(Effect::Reload),
            Action::Help => {
                self.ui = Ui::Help {
                    query: None,
                    offset: 0,
                }
            }
            Action::WorkspacePicker => self.ui = Ui::Picker(wi),
            Action::NewWorkspace => self.ui = Ui::Prompt(Prompt::NewWorkspace, String::new()),
            Action::RenameWorkspace => {
                self.ui = Ui::Prompt(Prompt::RenameWorkspace, self.workspaces[wi].name.clone())
            }
            Action::RenameTab => {
                self.ui = Ui::Prompt(
                    Prompt::RenameTab,
                    self.workspaces[wi].tabs[active]
                        .name
                        .clone()
                        .unwrap_or_default(),
                )
            }
            Action::NextTab => self.workspaces[wi].active = (active + 1) % count,
            Action::PrevTab => self.workspaces[wi].active = (active + count - 1) % count,
            Action::MoveTabLeft | Action::MoveTabRight => {
                let to = if action == Action::MoveTabLeft {
                    active.checked_sub(1)
                } else {
                    Some(active + 1).filter(|t| *t < count)
                };
                if let Some(to) = to {
                    self.workspaces[wi].tabs.swap(active, to);
                    self.workspaces[wi].active = to;
                }
            }
            Action::FleetPicker => {
                self.ui = Ui::Fleets {
                    filter: String::new(),
                    sel: 0,
                }
            }
            Action::ToggleFleet => {
                self.show_fleet = !self.show_fleet;
                if self.show_fleet {
                    self.sidebar = true;
                }
                self.relayout();
                self.message = Some(match crate::config::remember_fleet(self.show_fleet) {
                    Ok(()) => format!(
                        "Clusters {} · Ctrl+B F to toggle",
                        if self.show_fleet { "shown" } else { "hidden" }
                    ),
                    Err(e) => format!("Could not save preference: {e}"),
                });
            }
            Action::ToggleSidebar => {
                self.sidebar = !self.sidebar;
                self.relayout();
            }
            Action::DuplicateSsh => {
                if let Some(host) = self.focused().and_then(|p| p.host.clone()) {
                    self.open_host(host, spawn);
                } else {
                    self.message = Some("Focus an SSH pane to duplicate it".into());
                }
            }
            Action::NewTab if count >= MAX_TABS => {
                self.message = Some(format!("a workspace holds at most {MAX_TABS} tabs"))
            }
            Action::NewTab if !self.room(0, 1) => {}
            Action::NewTab => {
                let cwd = self.focused().and_then(PaneRt::cwd);
                if let Some(pane) = self.spawn_shell(spawn, cwd) {
                    let w = &mut self.workspaces[wi];
                    w.tabs.insert(active + 1, Tab::new(pane));
                    w.active = active + 1;
                    self.relayout();
                }
            }
            Action::CloseTab => {
                for p in self.drop_tab(wi, active).panes {
                    p.hang_up();
                }
            }
            Action::CloseWorkspace => {
                for _ in 0..count {
                    for p in self.drop_tab(wi, 0).panes {
                        p.hang_up();
                    }
                }
            }
            Action::AcceptClipboard => {
                if let Some((_, _, text)) = self.pending_clip.take().filter(|(id, when, _)| {
                    when.elapsed().as_secs() < 30 && self.focused().is_some_and(|p| p.id == *id)
                }) {
                    fx.push(Effect::Copy(text));
                } else {
                    self.message = Some("no clipboard request for this pane".into());
                }
            }
            Action::CopyMode => {
                if let Some(p) = self.focused() {
                    self.copy = Copy::start(&p.term);
                    self.ui = Ui::Copy;
                }
            }
            Action::SplitRight => self.split(true, spawn),
            Action::SplitDown => self.split(false, spawn),
            Action::ClosePane => {
                let id = self.workspaces[wi].tabs[active].focus;
                if let Some(p) = self.take_pane(wi, active, id) {
                    p.hang_up();
                }
            }
            Action::Inspect => {
                if let Some(p) = self.focused()
                    && let Some(pid) = p.foreground()
                {
                    fx.push(Effect::Inspect(p.id, pid));
                } else {
                    self.message = Some("foreground process unavailable".into());
                }
            }
            Action::Zoom | Action::Float => {
                let t = &mut self.workspaces[wi].tabs[active];
                let floating = action == Action::Float;
                t.zoom = (!t.zoom || t.floating != floating) && (floating || t.panes.len() > 1);
                t.floating = floating && t.zoom;
                self.relayout();
            }
            Action::ResizeMode => {
                let t = &self.workspaces[wi].tabs[active];
                if t.panes.len() > 1 && !t.zoom {
                    self.ui = Ui::Resize;
                }
            }
            Action::FocusLeft | Action::FocusRight | Action::FocusUp | Action::FocusDown => {
                let dir = match action {
                    Action::FocusLeft => Dir::Left,
                    Action::FocusRight => Dir::Right,
                    Action::FocusUp => Dir::Up,
                    _ => Dir::Down,
                };
                let t = &mut self.workspaces[wi].tabs[active];
                if let Some(id) = layout::neighbor(&t.place(area).0, t.focus, dir) {
                    t.focus = id;
                }
            }
            Action::NextPane | Action::PrevPane => {
                let t = &mut self.workspaces[wi].tabs[active];
                let by = if action == Action::NextPane {
                    1
                } else {
                    t.panes.len().saturating_sub(1)
                };
                if let Some(id) = step(t, by).filter(|_| !t.zoom) {
                    t.focus = id;
                }
            }
            Action::Back | Action::Forward => self.navigate(action == Action::Forward),
            Action::JumpBlocked => self.jump_blocked(),
            Action::Goto => {
                self.ui = Ui::Goto {
                    filter: String::new(),
                    sel: 0,
                }
            }
            Action::RenamePane => {
                let now = self
                    .focused()
                    .and_then(|p| p.name.clone())
                    .unwrap_or_default();
                self.ui = Ui::Prompt(Prompt::RenamePane, now);
            }
            Action::SwapLeft | Action::SwapRight | Action::SwapUp | Action::SwapDown => {
                let dir = match action {
                    Action::SwapLeft => Dir::Left,
                    Action::SwapRight => Dir::Right,
                    Action::SwapUp => Dir::Up,
                    _ => Dir::Down,
                };
                let t = &mut self.workspaces[wi].tabs[active];
                if let Some(other) =
                    layout::neighbor(&t.place(area).0, t.focus, dir).filter(|_| !t.zoom)
                {
                    t.tree.swap(t.focus, other);
                }
                self.relayout();
            }
            Action::EditScrollback => fx.push(Effect::EditScrollback),
            Action::HostPicker => fx.push(Effect::PickHost),
        }
        if self.workspaces.is_empty() {
            fx.push(Effect::Stop);
        }
    }
}
