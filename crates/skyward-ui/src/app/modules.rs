//! The KernelSU modules under `/data/adb/modules`, as the pages show them,
//! and what a switch on the module page does.

use super::*;

/// One module KernelSU starts from `/data/adb/modules`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelSuModule {
    /// The module's folder name, which is the name KernelSU knows it by.
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    /// Whether the module is not disabled by a `disable` file.
    pub enabled: bool,
    /// Whether KernelSU will remove the module on the next start.
    pub remove: bool,
}

/// What the module page shows: the modules read, being read, or why they
/// could not be.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum KernelSuModules {
    /// The page has not asked for them yet.
    #[default]
    Unread,
    Loading,
    Listed(Vec<KernelSuModule>),
    Failed(String),
}

impl KernelSuModules {
    pub fn listed(&self) -> Option<&[KernelSuModule]> {
        match self {
            KernelSuModules::Listed(modules) => Some(modules),
            _ => None,
        }
    }

    pub fn module(&self, index: usize) -> Option<&KernelSuModule> {
        self.listed()?.get(index)
    }
}

impl App {
    /// The module page is about to read the modules.
    pub fn modules_loading(&mut self) {
        self.state.modules = KernelSuModules::Loading;
        self.state.module_busy = None;
        self.state.module_error = None;
        self.refresh();
    }

    /// Take in what reading the modules found, or why it failed.
    pub fn set_modules(&mut self, result: std::result::Result<Vec<KernelSuModule>, String>) {
        self.state.module_busy = None;
        self.state.module_error = None;
        self.state.modules = match result {
            Ok(modules) => KernelSuModules::Listed(modules),
            Err(why) => KernelSuModules::Failed(why),
        };
        self.refresh();
    }

    /// A switch that could not be written says why, leaving the modules the
    /// page has.
    pub fn module_failed(&mut self, why: String) {
        self.state.module_busy = None;
        self.state.module_error = Some(why);
        self.refresh();
    }

    /// Turn a module's `disable` file on or off. The switch is held until
    /// the runtime has written it and read the modules anew.
    pub(super) fn toggle_module(&mut self, index: usize, now: u64) -> Vec<Effect> {
        let l = self.state.lang;
        if self.state.module_busy.is_some() {
            return Vec::new();
        }
        let Some(module) = self.state.modules.module(index).cloned() else {
            return Vec::new();
        };
        if module.remove {
            self.say(
                l.among(
                    "该模块将在下次启动时移除",
                    "該模組將在下次啟動時移除",
                    "This module will be removed on the next start",
                ),
                now,
            );
            return Vec::new();
        }
        self.state.module_busy = Some(module.id.clone());
        self.refresh();
        vec![Effect::SetModule {
            id: module.id,
            enabled: !module.enabled,
        }]
    }
}
