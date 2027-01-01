use super::*;

impl State {
    pub fn fleets(&self, filter: &str) -> Vec<(&str, usize)> {
        let mut counts = std::collections::BTreeMap::new();
        for m in self.config.inventory.values() {
            *counts.entry(m.cluster.as_str()).or_default() += 1;
        }
        for name in self.config.local_clusters.keys() {
            counts.entry(name.as_str()).or_default();
        }
        let query = filter.to_ascii_lowercase();
        counts
            .into_iter()
            .filter(|(name, _)| name.to_ascii_lowercase().contains(&query))
            .collect()
    }
    pub(super) fn cluster_menu(&mut self, id: String, x: u16, y: u16, spawn: Spawn) {
        let local = self.config.local_clusters.contains_key(&id);
        if id.contains('/') || (!local && !self.fleet_current(&id)) {
            self.fleet_tab(&id, "menu", spawn);
        } else {
            self.last_click = None;
            self.ui = Ui::Menu {
                x,
                y,
                items: FLEET_MENU
                    .iter()
                    .filter(|label| {
                        !local
                            || !matches!(
                                label.as_bytes()[0],
                                b'f' | b'h' | b'k' | b'g' | b't' | b'r'
                            )
                    })
                    .map(|label| MenuItem::Fleet(id.clone(), label))
                    .collect(),
                sel: 0,
            };
        }
    }
    pub(super) fn setup_tab(&mut self, action: &str, spawn: Spawn) {
        if crate::config::OWN_SETTINGS.get().is_some() {
            self.message = Some("Use a standard session for shared cluster setup".into());
            return;
        }
        let program = vec![
            "/proc/self/exe".into(),
            "__setup".into(),
            action.trim().into(),
        ];
        if let Err(e) = self.open_tab(
            Launch {
                program: Some(program),
                ..Launch::default()
            },
            Some("Settings".into()),
            spawn,
        ) {
            self.message = Some(e);
        }
    }
    fn fleet_current(&self, id: &str) -> bool {
        crate::inventory::load().is_ok_and(|now| {
            crate::inventory::stamp(&now, id) == crate::inventory::stamp(&self.config.inventory, id)
        })
    }
    pub(super) fn fleet_tab(&mut self, id: &str, action: &str, spawn: Spawn) {
        let program = vec![
            "/proc/self/exe".into(),
            "__fleet_review".into(),
            id.to_owned(),
            crate::inventory::target_stamp(&self.config.inventory, &self.config.local_clusters, id),
            action.into(),
        ];
        if let Err(e) = self.open_tab(
            Launch {
                program: Some(program),
                ..Launch::default()
            },
            Some(format!("Fleet {id}")),
            spawn,
        ) {
            self.message = Some(e);
        }
    }
    pub(super) fn select_menu(&mut self, item: &MenuItem, spawn: Spawn, fx: &mut Vec<Effect>) {
        match item {
            MenuItem::Action(Action::NewWorkspace) => self.new_workspace(String::new(), spawn),
            MenuItem::Action(a) => self.run(*a, spawn, fx),
            MenuItem::Fleet(id, label) => {
                let key = &label[..1];
                match key {
                    "C" => (),
                    "g" | "t" | "r" => {
                        if !self.fleet_current(id) {
                            self.fleet_tab(id, "menu", spawn);
                            return;
                        }
                        let all: Vec<_> = self
                            .config
                            .inventory
                            .iter()
                            .filter(|(_, m)| m.cluster == *id)
                            .map(|(k, _)| k.clone())
                            .collect();
                        if key == "r" {
                            self.ui = Ui::Hosts {
                                all,
                                selected: vec![],
                                details: false,
                                filter: String::new(),
                                sel: 0,
                            };
                            return;
                        }
                        let layout = if key == "g" { "grid" } else { "tabs" };
                        if let Err(e) = crate::inventory::tabs(&all, layout)
                            .and_then(|tabs| self.add_workspace(id, &tabs, false, spawn))
                        {
                            self.message = Some(e);
                        }
                    }
                    _ => self.fleet_tab(id, key, spawn),
                }
            }
        }
    }
    pub(super) fn open_menu(&mut self, x: u16, y: u16, items: &'static [Action]) {
        self.last_click = None;
        self.ui = Ui::Menu {
            x,
            y,
            items: items.iter().copied().map(MenuItem::Action).collect(),
            sel: 0,
        };
    }

    pub fn menu_border(&self, rows: usize) -> u16 {
        u16::from(usize::from(self.size.1) >= rows + 3)
    }

    /// Where a menu asked for at this point is drawn so that it stays on the screen.
    pub fn menu_corner(&self, x: u16, y: u16, rows: usize) -> (u16, u16) {
        let (w, h) = self.size;
        (
            x.min(w.saturating_sub(MENU_WIDTH)),
            y.min(h.saturating_sub(rows as u16 + 1 + 2 * self.menu_border(rows))),
        )
    }
}
