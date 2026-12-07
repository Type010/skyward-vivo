//! Patching init_boot with a manager's KernelSU-compatible patcher, and
//! writing it back.

use anyhow::{Context, Result, bail, ensure};
use skyward_config::managers::Manager;
use skyward_config::ramdisk as paths;
use skyward_install::image;
use skyward_vab::Slot;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Which slots' init_boot to work on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Slots {
    #[default]
    Current,
    Other,
    Both,
}

/// What the patcher is asked for beside patching init_boot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub kmi: Option<String>,
    pub allow_shell: bool,
    pub enable_adbd: bool,
    pub block_modules: Vec<String>,
    pub spoof_release: Option<String>,
    pub spoof_version: Option<String>,
}

pub enum Task {
    /// Patch the chosen slots' init_boot, then write them back.
    Patch {
        manager: String,
        slots: Slots,
        options: Options,
    },
    /// Write the saved stock images back.
    Restore { slots: Slots },
}

pub enum Event {
    Progress {
        slot: Slot,
        done: u64,
        total: u64,
    },
    Ended(Result<Outcome, String>),
}

#[derive(Debug, Clone)]
pub struct Outcome {
    /// The slots worked on.
    pub slots: Vec<Slot>,
    /// The stock init_boot saved before patching, or the image restored.
    pub backups: Vec<PathBuf>,
    /// The patched images, which are none when stock ones were restored.
    pub patched: Vec<PathBuf>,
}

pub struct Worker {
    worker: skyward_sys::worker::Worker<Event>,
}

impl Worker {
    pub fn start(task: Task) -> Result<Worker> {
        let worker = skyward_sys::worker::Worker::start("root", move |teller| {
            let result = match task {
                Task::Patch { manager, slots, options } => patch(&manager, slots, options, &teller).map_err(|e| format!("{e:#}")),
                Task::Restore { slots } => restore(slots, &teller).map_err(|e| format!("{e:#}")),
            };
            teller.tell(Event::Ended(result));
        });
        Ok(Worker { worker: worker? })
    }

    pub fn fd(&self) -> std::os::fd::RawFd {
        self.worker.fd()
    }

    pub fn events(&self) -> Vec<Event> {
        self.worker.events()
    }
}

/// The patchers the recovery carries, as the packer wrote them.
pub fn managers() -> Result<Vec<Manager>> {
    let path = Path::new("/").join(paths::MANAGERS);
    Ok(skyward_config::managers::Managers::load(&path)?.list)
}

fn find_manager(id: &str) -> Result<Manager> {
    managers()?
        .into_iter()
        .find(|manager| manager.id == id)
        .with_context(|| format!("the manager {id} is not in this recovery"))
}

fn ramdisk_path(at: &str) -> PathBuf {
    Path::new("/").join(at)
}

/// The init_boot partitions of the slots `which` names, with their sizes.
fn targets(which: Slots) -> Result<Vec<(Slot, PathBuf, u64)>> {
    let current = skyward_vab::current_slot()?.context("not an A/B phone")?;
    let dir = Path::new("/dev/block/by-name");
    for slot in [Slot::A, Slot::B] {
        let path = image::device(dir, "init_boot", slot);
        ensure!(path.exists(), "{} is not there", path.display());
    }
    let slots: Vec<Slot> = match which {
        Slots::Current => vec![current],
        Slots::Other => vec![current.other()],
        Slots::Both => vec![Slot::A, Slot::B],
    };
    slots
        .into_iter()
        .map(|slot| {
            let device = image::device(dir, "init_boot", slot);
            let size = skyward_block::size_bytes(&device)?;
            Ok((slot, device, size))
        })
        .collect()
}

fn check_unlocked() -> Result<()> {
    match skyward_block::boot_param("androidboot.vbmeta.device_state")?.as_deref() {
        Some("locked") => bail!("the bootloader is locked"),
        _ => Ok(()),
    }
}

fn check_safe() -> Result<()> {
    check_unlocked()?;
    ensure!(
        skyward_vab::snapshot_state()? == skyward_vab::SnapshotState::None,
        "an update is under way"
    );
    skyward_systems::install::ensure_installed()
        .context("the second system's boot set cannot be put back")?;
    ensure!(
        skyward_systems::install::state()?.system.is_none(),
        "a second system is installed; remove it in Dual boot first"
    );
    Ok(())
}

fn patch(manager_id: &str, slots: Slots, options: Options, teller: &skyward_sys::worker::Teller<Event>) -> Result<Outcome> {
    check_safe()?;
    let manager = find_manager(manager_id)?;
    validate_options(&manager, &options)?;
    let patcher = ramdisk_path(&manager.ksud);
    ensure!(patcher.exists(), "{} is not in this recovery", patcher.display());
    let dir = Path::new("/tmp/skyward-root");
    fs::create_dir_all(dir).with_context(|| format!("make {}", dir.display()))?;
    let mut wrote = Vec::new();
    let mut backups = Vec::new();
    let mut patched = Vec::new();
    for target in targets(slots)? {
        let slot = target.0;
        match patch_slot(&manager, &patcher, &options, dir, target, teller) {
            Ok((backup, patched_at)) => {
                wrote.push(slot);
                backups.push(backup);
                patched.push(patched_at);
            }
            Err(e) => bail!("{e:#}; already written: {}", already(&wrote, &backups)),
        }
    }
    Ok(Outcome { slots: wrote, backups, patched })
}

/// A KMI for a kernel whose release carries no Android tag, as vivo's
/// kernels leave it out. The branch the kernel was built from follows its
/// major and minor version; the page lets a user choose another.
fn kmi_from_kernel() -> Option<String> {
    let release = fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    if release.contains("android") {
        return None;
    }
    let mut parts = release.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    let kmi = match (major, minor) {
        (5, 15) => "android13-5.15",
        (6, 1) => "android14-6.1",
        (6, 6) => "android15-6.6",
        (6, 12) => "android16-6.12",
        (6, 18) => "android17-6.18",
        _ => return None,
    };
    Some(kmi.to_string())
}

fn validate_options(manager: &Manager, options: &Options) -> Result<()> {
    if options.allow_shell {
        ensure!(manager.supports("allow-shell"), "{} cannot always allow shell root", manager.name);
    }
    if options.enable_adbd {
        ensure!(manager.supports("enable-adbd"), "{} cannot force adb on", manager.name);
    }
    if !options.block_modules.is_empty() {
        ensure!(manager.supports("block-module"), "{} cannot block kernel modules", manager.name);
    }
    let release = options.spoof_release.as_deref().map(str::trim).unwrap_or("");
    let version = options.spoof_version.as_deref().map(str::trim).unwrap_or("");
    if !release.is_empty() || !version.is_empty() {
        ensure!(
            manager.supports("spoof-release") && manager.supports("spoof-version"),
            "{} cannot spoof the kernel version",
            manager.name
        );
        ensure!(
            !release.is_empty() && !version.is_empty(),
            "kernel version spoof needs both release and version"
        );
    }
    Ok(())
}

fn patch_slot(
    manager: &Manager,
    patcher: &Path,
    options: &Options,
    dir: &Path,
    target: (Slot, PathBuf, u64),
    teller: &skyward_sys::worker::Teller<Event>,
) -> Result<(PathBuf, PathBuf)> {
    let (slot, device, size) = target;
    let stock = dir.join(format!("stock_{}.img", slot.letter()));
    copy_partition(&device, &stock, size)?;
    let out = dir.join(format!("out_{}", slot.letter()));
    fs::create_dir_all(&out).with_context(|| format!("make {}", out.display()))?;
    let patched = out.join("init_boot.img");
    let mut command = Command::new(patcher);
    command
        .arg("boot-patch")
        .arg("-b")
        .arg(&stock)
        .arg("-o")
        .arg(&out)
        .arg("--out-name")
        .arg("init_boot.img");
    let chosen = options.kmi.as_deref().filter(|kmi| !kmi.is_empty());
    let fallback = if chosen.is_none() { kmi_from_kernel() } else { None };
    if let Some(kmi) = chosen.or(fallback.as_deref()) {
        command.arg("--kmi").arg(kmi);
    }
    if options.allow_shell {
        command.arg("--allow-shell");
    }
    if options.enable_adbd {
        command.arg("--enable-adbd");
    }
    for module in &options.block_modules {
        command.arg("--block-module").arg(module);
    }
    if let (Some(release), Some(version)) = (options.spoof_release.as_deref(), options.spoof_version.as_deref()) {
        command.arg("--spoof-release").arg(release.trim()).arg("--spoof-version").arg(version.trim());
    }
    if manager.supports("partition") {
        command.arg("--partition").arg("init_boot");
    }
    command.env("LD_LIBRARY_PATH", "/system/lib64:/vendor/lib64");
    let output = command
        .output()
        .with_context(|| format!("run {}", patcher.display()))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let out = String::from_utf8_lossy(&output.stdout);
        bail!("ksud failed: {err}{out}");
    }
    ensure!(patched.exists(), "ksud made no init_boot.img");

    let len = fs::metadata(&patched)?.len();
    ensure!(
        len <= size,
        "the patched image is {len} bytes, more than the {size} the partition holds"
    );
    let mut file = File::open(&patched)?;
    let kind = image::open(&mut file, len)?.kind;
    ensure!(
        matches!(kind, image::ImageKind::Boot { kernel: false, .. }),
        "ksud did not make an init_boot image"
    );

    // The copy in memory goes with the next start; the one in internal
    // storage stays, where it can be written. The page names the copy that
    // will still be there.
    let kept = stock.clone();
    let mut backup = kept.clone();
    let shared = Path::new("/sdcard");
    let saved = shared.join(format!("skyward-root/init_boot_stock_{}.img", slot.letter()));
    if shared.is_dir() && fs::create_dir_all(shared.join("skyward-root")).is_ok() && fs::copy(&kept, &saved).is_ok() {
        backup = saved;
    }

    if let Err(e) = write_image(&patched, len, &device, slot, teller) {
        bail!("{e:#}; the stock init_boot is saved at {}", backup.display());
    }
    let _ = skyward_sys::kmsg(&format!("ksud patched {} and wrote it back", device.display()));
    Ok((backup, patched))
}

fn already(slots: &[Slot], backups: &[PathBuf]) -> String {
    if slots.is_empty() {
        return "none".into();
    }
    slots
        .iter()
        .zip(backups)
        .map(|(slot, backup)| format!("{} ({})", slot.letter(), backup.display()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn restore(slots: Slots, teller: &skyward_sys::worker::Teller<Event>) -> Result<Outcome> {
    check_safe()?;
    let mut plans = Vec::new();
    for (slot, device, size) in targets(slots)? {
        plans.push((slot, device, size, backup_for(slot)?));
    }
    let mut wrote = Vec::new();
    let mut backups = Vec::new();
    for (slot, device, size, backup) in plans {
        let len = fs::metadata(&backup)?.len();
        ensure!(
            len <= size,
            "the stock image is {len} bytes, more than the {size} the partition holds"
        );
        write_image(&backup, len, &device, slot, teller)?;
        wrote.push(slot);
        backups.push(backup);
    }
    Ok(Outcome {
        slots: wrote,
        backups,
        patched: vec![],
    })
}

/// The stock init_boot saved for `slot`: the copy kept in memory first,
/// then the one in internal storage.
fn backup_for(slot: Slot) -> Result<PathBuf> {
    let kept = Path::new("/tmp/skyward-root").join(format!("stock_{}.img", slot.letter()));
    if kept.exists() {
        return Ok(kept);
    }
    let saved = Path::new("/sdcard").join(format!("skyward-root/init_boot_stock_{}.img", slot.letter()));
    ensure!(saved.exists(), "no stock init_boot was saved for slot {}", slot.letter());
    Ok(saved)
}

/// Copy a partition's bytes to a file: `fs::copy` takes only regular files,
/// and a block device is read to the end of its partition.
fn copy_partition(device: &Path, to: &Path, size: u64) -> Result<()> {
    const CHUNK: usize = 1 << 20;
    let mut from = File::open(device).with_context(|| format!("open {}", device.display()))?;
    let mut out = File::create(to).with_context(|| format!("make {}", to.display()))?;
    let mut buf = vec![0u8; CHUNK];
    let mut left = size;
    while left > 0 {
        let want = left.min(CHUNK as u64) as usize;
        let n = from.read(&mut buf[..want]).with_context(|| format!("read {}", device.display()))?;
        ensure!(n > 0, "{} ended after {} of its {} bytes", device.display(), size - left, size);
        out.write_all(&buf[..n]).with_context(|| format!("write {}", to.display()))?;
        left -= n as u64;
    }
    out.sync_all().with_context(|| format!("write {}", to.display()))?;
    Ok(())
}

fn write_image(
    path: &Path,
    len: u64,
    device: &Path,
    slot: Slot,
    teller: &skyward_sys::worker::Teller<Event>,
) -> Result<()> {
    let kept = skyward_block::mount::release(device)
        .with_context(|| format!("release {}", device.display()))?;
    let read_only = skyward_block::read_only(device)?;
    if read_only {
        skyward_block::set_read_only(device, false)?;
    }
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut last = Instant::now() - Duration::from_secs(1);
    let mut progress = |done: u64, total: u64| {
        if last.elapsed() >= Duration::from_millis(100) {
            last = Instant::now();
            teller.tell(Event::Progress { slot, done, total });
        }
    };
    let result = image::flash(&mut file, len, &[device.to_path_buf()], &mut progress);
    if read_only {
        let _ = skyward_block::set_read_only(device, true);
    }
    let restored = skyward_block::mount::restore(device, &kept);
    result?;
    restored?;
    Ok(())
}
