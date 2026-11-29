//! KernelSU's modules, read from and switched in the device-encrypted
//! `/data/adb/modules` once the data partition is open.

use anyhow::{Context, Result, ensure};
use skyward_ui::app::KernelSuModule;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Where KernelSU keeps the module folders.
const ROOT: &str = "/data/adb/modules";

/// Read the modules KernelSU would start, newest folder order sorted by the
/// names the modules give themselves.
pub fn read() -> Result<Vec<KernelSuModule>> {
    let root = Path::new(ROOT);
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut modules = Vec::new();
    for entry in fs::read_dir(root).with_context(|| format!("read {}", root.display()))? {
        let entry = entry.with_context(|| format!("read {}", root.display()))?;
        let kind = entry
            .file_type()
            .with_context(|| format!("look at {}", entry.path().display()))?;
        // A link is not a module folder, even where it points at one.
        if !kind.is_dir() {
            continue;
        }
        let dir = entry.path();
        let id = entry.file_name().to_string_lossy().into_owned();
        if !valid_id(&id) {
            continue;
        }
        let prop = match fs::read(dir.join("module.prop")) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("read {}/module.prop", dir.display())),
        };
        let fields = fields(&prop);
        let value = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
                .unwrap_or_default()
        };
        let name = match value("name") {
            "" => id.clone(),
            name => name.to_string(),
        };
        modules.push(KernelSuModule {
            id,
            name,
            version: value("version").to_string(),
            author: value("author").to_string(),
            description: value("description").to_string(),
            enabled: !dir.join("disable").exists(),
            remove: dir.join("remove").exists(),
        });
    }
    modules.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(modules)
}

/// Write or take away the `disable` file of the module `id`, as KernelSU
/// reads it when it next starts. Nothing else of the module is touched.
pub fn set_enabled(id: &str, enabled: bool) -> Result<()> {
    let dir = module_dir(id)?;
    ensure!(
        !dir.join("remove").exists(),
        "{} is marked for removal",
        dir.display()
    );
    let disable = dir.join("disable");
    if enabled {
        match fs::remove_file(&disable) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("remove {}", disable.display())),
        }
    } else {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(&disable)
            .with_context(|| format!("open {}", disable.display()))?;
        file.write_all(b"")
            .with_context(|| format!("write {}", disable.display()))?;
        file.sync_all()
            .with_context(|| format!("sync {}", disable.display()))
    }
}

/// The folder of a module by the name KernelSU knows it by.
fn module_dir(id: &str) -> Result<PathBuf> {
    ensure!(valid_id(id), "{id:?} is not a module name");
    let dir = Path::new(ROOT).join(id);
    let kind = fs::symlink_metadata(&dir).with_context(|| format!("look at {}", dir.display()))?;
    ensure!(
        kind.file_type().is_dir(),
        "{} is not a module folder",
        dir.display()
    );
    Ok(dir)
}

/// Whether `id` can name one folder under [`ROOT`] and no other.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// The `key=value` lines of a module's `module.prop`, in the order they
/// appear; a line without a key, or a comment, is left out.
fn fields(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            if key.is_empty() {
                return None;
            }
            Some((key.to_string(), value.trim().to_string()))
        })
        .collect()
}
