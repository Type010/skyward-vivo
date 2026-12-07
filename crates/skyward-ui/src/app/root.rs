//! The KernelSU-family patcher page: which manager and slots it works on,
//! how it is set up, and where the stock init_boot and manager app went.

use super::{App, Effect, Layer, Screen};

/// The kernel module interfaces a manager may carry a patcher module for.
pub const KMIS: [&str; 8] = [
    "android12-5.10",
    "android13-5.10",
    "android13-5.15",
    "android14-5.15",
    "android14-6.1",
    "android15-6.6",
    "android16-6.12",
    "android17-6.18",
];

/// A patcher the recovery carries.
#[derive(Clone, Debug, PartialEq)]
pub struct ManagerInfo {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub features: Vec<String>,
}

impl ManagerInfo {
    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|known| known == feature)
    }

    pub fn supports_spoof(&self) -> bool {
        self.supports("spoof-release") && self.supports("spoof-version")
    }
}

/// Which slots' init_boot the page patches or restores.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RootSlot {
    #[default]
    Current,
    Other,
    Both,
}

/// Which list is open over the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootPick {
    Manager,
    Slot,
    Kmi,
}

/// A switch on the more-options page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootSwitch {
    AllowShell,
    EnableAdbd,
    Spoof,
}

/// A text field on the more-options page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RootField {
    #[default]
    BlockModules,
    SpoofRelease,
    SpoofVersion,
}

/// What the patcher is asked to do beside patching init_boot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RootOptions {
    pub slot: RootSlot,
    pub kmi: Option<String>,
    pub allow_shell: bool,
    pub enable_adbd: bool,
    pub block_modules: String,
    pub spoof: bool,
    pub spoof_release: String,
    pub spoof_version: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RootState {
    /// Whether the recovery carries a patcher.
    pub available: bool,
    pub managers: Vec<ManagerInfo>,
    /// Which manager the page uses.
    pub manager: usize,
    pub slot: RootSlot,
    /// The interface to choose a module for; none lets the patcher find it.
    pub kmi: Option<String>,
    pub allow_shell: bool,
    pub enable_adbd: bool,
    pub spoof: bool,
    pub block_modules: String,
    pub spoof_release: String,
    pub spoof_version: String,
    /// The list open over the page, if one is.
    pub pick: Option<RootPick>,
    /// The text field the keyboard types into, while the keyboard is open.
    pub field: Option<RootField>,
    pub busy: bool,
    /// How much of the image has been written, and for which slot.
    pub progress: Option<(String, u64, u64)>,
    pub error: Option<String>,
    /// The saved stock init_boot, once one has been made.
    pub backup: Option<String>,
    /// What the last patch or restore did.
    pub result: Option<String>,
}

#[derive(Debug)]
pub enum RootEnd {
    Patched {
        slots: String,
        backup: String,
        patched: String,
    },
    Restored {
        slots: String,
        backup: String,
    },
    Failed(String),
}

impl App {
    /// The runtime says which patchers the recovery carries.
    pub fn set_root_managers(&mut self, managers: Vec<ManagerInfo>) {
        self.state.root.available = !managers.is_empty();
        self.state.root.managers = managers;
        let last = self.state.root.managers.len().saturating_sub(1);
        self.state.root.manager = self.state.root.manager.min(last);
        self.refresh();
    }

    pub fn root_manager(&self) -> Option<&ManagerInfo> {
        self.state.root.managers.get(self.state.root.manager)
    }

    pub(super) fn root_pick(&mut self, pick: RootPick, now: u64) -> Vec<Effect> {
        self.state.root.pick = Some(pick);
        self.row_press = None;
        self.row_art = None;
        self.refresh();
        let _ = now;
        Vec::new()
    }

    pub(super) fn root_take(&mut self, pick: RootPick, at: usize, now: u64) -> Vec<Effect> {
        match pick {
            RootPick::Manager => {
                if at < self.state.root.managers.len() {
                    self.state.root.manager = at;
                    let (spoof, shell, adb, block) = {
                        let manager = &self.state.root.managers[at];
                        (
                            manager.supports_spoof(),
                            manager.supports("allow-shell"),
                            manager.supports("enable-adbd"),
                            manager.supports("block-module"),
                        )
                    };
                    if !spoof {
                        self.state.root.spoof = false;
                    }
                    if !shell {
                        self.state.root.allow_shell = false;
                    }
                    if !adb {
                        self.state.root.enable_adbd = false;
                    }
                    if !block {
                        self.state.root.block_modules.clear();
                    }
                }
            }
            RootPick::Slot => {
                self.state.root.slot = match at {
                    1 => RootSlot::Other,
                    2 => RootSlot::Both,
                    _ => RootSlot::Current,
                };
            }
            RootPick::Kmi => {
                self.state.root.kmi = match at {
                    0 => None,
                    at => KMIS.get(at - 1).map(|kmi| (*kmi).to_string()),
                };
            }
        }
        self.state.root.pick = None;
        self.refresh();
        let _ = now;
        Vec::new()
    }

    pub(super) fn root_close(&mut self, now: u64) -> Vec<Effect> {
        self.state.root.pick = None;
        self.refresh();
        let _ = now;
        Vec::new()
    }

    pub(super) fn root_toggle(&mut self, switch: RootSwitch, now: u64) -> Vec<Effect> {
        let spoof = self.root_manager().is_some_and(ManagerInfo::supports_spoof);
        let r = &mut self.state.root;
        match switch {
            RootSwitch::AllowShell => r.allow_shell = !r.allow_shell,
            RootSwitch::EnableAdbd => r.enable_adbd = !r.enable_adbd,
            RootSwitch::Spoof if spoof => r.spoof = !r.spoof,
            RootSwitch::Spoof => {
                let said = self.state.lang.among(
                    "当前管理器不支持内核版本伪装。",
                    "目前管理器不支援核心版本偽裝。",
                    "This manager does not support kernel version spoofing.",
                );
                self.say(said, now);
                return Vec::new();
            }
        }
        self.refresh();
        let _ = now;
        Vec::new()
    }

    pub(super) fn root_advanced(&mut self, now: u64) -> Vec<Effect> {
        self.state.root.field = None;
        self.state.layer = Layer::Letters;
        self.open(Screen::RootAdvanced);
        let _ = now;
        Vec::new()
    }

    pub(super) fn root_type(&mut self, field: RootField, now: u64) -> Vec<Effect> {
        if self.state.root.field != Some(field) {
            self.state.root.field = Some(field);
            self.refresh();
        }
        let _ = now;
        Vec::new()
    }

    pub(super) fn patch_root(&mut self, now: u64) -> Vec<Effect> {
        if self.state.root.busy || !self.state.root.available {
            return Vec::new();
        }
        let Some(manager) = self.root_manager() else { return Vec::new() };
        let manager_id = manager.id.clone();
        let supports_spoof = manager.supports_spoof();
        if self.state.root.spoof && !supports_spoof {
            let said = self.state.lang.among(
                "当前管理器不支持内核版本伪装。",
                "目前管理器不支援核心版本偽裝。",
                "This manager does not support kernel version spoofing.",
            );
            self.say(said, now);
            return Vec::new();
        }
        if self.state.root.spoof && (self.state.root.spoof_release.trim().is_empty() || self.state.root.spoof_version.trim().is_empty()) {
            let said = self.state.lang.among(
                "开启内核版本伪装时，release 和 version 都要填写。",
                "開啟核心版本偽裝時，release 和 version 都要填寫。",
                "Kernel version spoofing needs both a release and a version.",
            );
            self.say(said, now);
            return Vec::new();
        }
        let options = RootOptions {
            slot: self.state.root.slot,
            kmi: self.state.root.kmi.clone(),
            allow_shell: self.state.root.allow_shell,
            enable_adbd: self.state.root.enable_adbd,
            block_modules: self.state.root.block_modules.clone(),
            spoof: self.state.root.spoof,
            spoof_release: self.state.root.spoof_release.clone(),
            spoof_version: self.state.root.spoof_version.clone(),
        };
        self.state.root.busy = true;
        self.state.root.progress = None;
        self.state.root.error = None;
        self.state.root.backup = None;
        self.state.root.result = None;
        self.refresh();
        vec![Effect::RootPatch {
            manager: manager_id,
            options,
        }]
    }

    pub(super) fn restore_root(&mut self, now: u64) -> Vec<Effect> {
        if self.state.root.busy {
            return Vec::new();
        }
        self.state.root.busy = true;
        self.state.root.progress = None;
        self.state.root.error = None;
        self.state.root.result = None;
        self.refresh();
        let _ = now;
        vec![Effect::RootRestore {
            slot: self.state.root.slot,
        }]
    }

    /// How much of the image has been written, while it is being written.
    pub fn root_progress(&mut self, slot: &str, done: u64, total: u64) {
        self.state.root.progress = (total > 0).then(|| (slot.to_string(), done, total));
        self.refresh();
    }

    pub fn root_ended(&mut self, end: RootEnd, now: u64) {
        self.state.root.busy = false;
        self.state.root.progress = None;
        match end {
            RootEnd::Patched { slots, backup, patched } => {
                let said = self.state.lang.among(
                    format!("init_boot 已修补（{slots}）"),
                    format!("init_boot 已修補（{slots}）"),
                    format!("init_boot patched ({slots})"),
                );
                self.state.root.backup = Some(backup);
                self.state.root.result = Some(patched);
                self.say(&said, now);
            }
            RootEnd::Restored { slots, backup } => {
                let said = self.state.lang.among(
                    format!("原厂 init_boot 已恢复（{slots}）"),
                    format!("原廠 init_boot 已恢復（{slots}）"),
                    format!("stock init_boot restored ({slots})"),
                );
                self.state.root.backup = Some(backup);
                self.state.root.result = Some(said.clone());
                self.say(&said, now);
            }
            RootEnd::Failed(why) => {
                self.state.root.error = Some(why.clone());
                self.say(&why, now);
            }
        }
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager(id: &str, name: &str, spoof: bool) -> ManagerInfo {
        ManagerInfo {
            id: id.into(),
            name: name.into(),
            version: None,
            features: if spoof {
                vec!["allow-shell".into(), "spoof-release".into(), "spoof-version".into()]
            } else {
                vec!["allow-shell".into()]
            },
        }
    }

    fn app() -> App {
        let mut app = App::new(Screen::Root, 1080, 2400, 3.0);
        app.set_root_managers(vec![manager("kernelsu", "KernelSU", false), manager("sukisu", "SukiSU", true)]);
        app
    }

    #[test]
    fn a_manager_is_taken_from_the_open_list() {
        let mut app = app();
        app.root_pick(RootPick::Manager, 0);
        assert_eq!(app.state.root.pick, Some(RootPick::Manager));
        app.root_take(RootPick::Manager, 1, 0);
        assert_eq!(app.state.root.manager, 1);
        assert_eq!(app.state.root.pick, None);
    }

    #[test]
    fn choosing_a_manager_without_spoofing_turns_spoofing_off() {
        let mut app = app();
        app.state.root.spoof = true;
        app.root_take(RootPick::Manager, 0, 0);
        assert!(!app.state.root.spoof);
    }

    #[test]
    fn the_slot_and_interface_are_taken_from_their_lists() {
        let mut app = app();
        app.root_take(RootPick::Slot, 2, 0);
        assert_eq!(app.state.root.slot, RootSlot::Both);
        app.root_take(RootPick::Kmi, 1, 0);
        assert_eq!(app.state.root.kmi.as_deref(), Some(KMIS[0]));
        app.root_take(RootPick::Kmi, 0, 0);
        assert_eq!(app.state.root.kmi, None);
    }

    #[test]
    fn patching_carries_the_manager_and_the_options() {
        let mut app = app();
        app.state.root.allow_shell = true;
        app.state.root.block_modules = "oplus_secure_guard, other".into();
        let fx = app.patch_root(0);
        let Effect::RootPatch { manager, options } = &fx[0] else { panic!("a patch") };
        assert_eq!(manager, "kernelsu");
        assert!(options.allow_shell);
        assert_eq!(options.block_modules, "oplus_secure_guard, other");
        assert!(app.state.root.busy);
    }

    #[test]
    fn spoofing_is_turned_down_where_the_manager_cannot() {
        let mut app = app();
        app.state.root.spoof = true;
        app.state.root.spoof_release = "5.15.149-android13-8".into();
        app.state.root.spoof_version = "#1 SMP PREEMPT".into();
        assert!(app.patch_root(0).is_empty(), "KernelSU does not spoof the kernel version");
        assert!(!app.state.root.busy);
    }

    #[test]
    fn a_spoof_without_both_values_is_turned_down() {
        let mut app = app();
        app.root_take(RootPick::Manager, 1, 0);
        app.state.root.spoof = true;
        app.state.root.spoof_release = "5.15.149-android13-8".into();
        assert!(app.patch_root(0).is_empty(), "a version is needed too");
        assert!(!app.state.root.busy);
    }

}
