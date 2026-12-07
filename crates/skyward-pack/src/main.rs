use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use sha2::{Digest, Sha256};
use skyward_config::ramdisk as paths;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

mod avb;
mod described;
mod remote;

use skyward_bootimg::{BootImage, Ramdisk};

/// Builds Skyward recovery images from a device's own stock images.
#[derive(Parser)]
#[command(name = "skyward-pack")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print an image's header and the files in its ramdisk.
    List { image: PathBuf },
    /// Write one ramdisk file to stdout.
    Cat { image: PathBuf, path: String },
    /// Unpack and pack an image's ramdisk unchanged, to check that a rebuilt
    /// archive keeps every entry.
    Repack { image: PathBuf, out: PathBuf },
    /// Join a kernel and another image's ramdisk into one boot image.
    Boot {
        /// Image holding the kernel (the device's boot partition).
        #[arg(long)]
        kernel: PathBuf,
        /// Image holding the ramdisk.
        #[arg(long)]
        ramdisk: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Build a Skyward recovery image on top of the device's stock recovery:
    /// its init, adbd, SELinux policy and libraries stay, the recovery
    /// service becomes Skyward. The image fills the whole partition and ends
    /// in an unsigned AVB footer of its own.
    Recovery {
        /// The device's stock recovery image: the whole partition, as the
        /// phone or a full update package holds it, ending in its AVB footer.
        #[arg(long)]
        stock: PathBuf,
        /// Skyward built for the device (aarch64-linux-android).
        #[arg(long)]
        binary: PathBuf,
        /// The first program of a system installed beside the installed
        /// one, skyward-system-init built for the device and linked
        /// statically.
        #[arg(long)]
        system_init: PathBuf,
        /// The device configuration, devices/<codename>.toml.
        #[arg(long)]
        config: PathBuf,
        /// The UI typeface.
        #[arg(long)]
        font: PathBuf,
        /// The terminal's monospaced typeface.
        #[arg(long)]
        mono: PathBuf,
        /// The monospaced typeface's licence, which goes with it.
        #[arg(long)]
        mono_license: PathBuf,
        /// The managers the recovery carries, each with its patcher and app.
        #[arg(long)]
        managers: Option<PathBuf>,
        /// One arm64 libksud.so, with no manager app.
        #[arg(long)]
        ksud: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
    /// Print the stock build a device's recovery is made on, as lines of
    /// name=value: its version, where its full update package is, and the
    /// SHA-256 of the recovery partition in that package. Given somewhere
    /// to write it, also take that partition out of the package on its
    /// server, reading only what the partition takes, and write it there
    /// once its SHA-256 is that one.
    Stock {
        /// The device configuration, devices/<codename>.toml.
        #[arg(long)]
        config: PathBuf,
        /// Where to write the stock recovery image.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Take what a device's own partitions say of the programs they carry
    /// out of its stock build's full update package on its server: the
    /// init scripts, the service descriptions, the accounts and the build
    /// properties of each partition that carries such programs, written
    /// under `out` as the partition and then the path in it. Only the
    /// parts of the package that hold these files are downloaded, each
    /// checked against the package's own sum of it.
    Described {
        /// The device configuration, devices/<codename>.toml.
        #[arg(long)]
        config: PathBuf,
        /// A partition to take them out of; vendor, odm and system_ext
        /// when none is named.
        #[arg(long = "partition")]
        partitions: Vec<String>,
        /// The folder to write the files under, which is not there yet.
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::List { image } => list(&image),
        Cmd::Cat { image, path } => {
            let rd = Ramdisk::decode(&BootImage::read(&image)?.ramdisk)?;
            let e = rd
                .find(&path)
                .with_context(|| format!("{path} is not in the ramdisk"))?;
            std::io::stdout().write_all(&e.data)?;
            Ok(())
        }
        Cmd::Repack { image, out } => {
            let mut img = BootImage::read(&image)?;
            img.ramdisk = Ramdisk::decode(&img.ramdisk)?.encode()?;
            write(&out, &img, &img.to_bytes()?)
        }
        Cmd::Boot {
            kernel,
            ramdisk,
            out,
        } => {
            let mut img = BootImage::read(&ramdisk)?;
            img.kernel = BootImage::read(&kernel)?.kernel;
            write(&out, &img, &img.to_bytes()?)
        }
        Cmd::Recovery {
            stock,
            binary,
            system_init,
            config,
            font,
            mono,
            mono_license,
            managers,
            ksud,
            out,
        } => {
            let size = partition_size(&stock)?;
            let mut img = BootImage::read(&stock)?;
            let mut rd = Ramdisk::decode(&img.ramdisk)?;
            // A stock recovery ramdisk has no third-party tree; refuse to build
            // on top of another custom recovery.
            if let Some(e) = rd
                .entries
                .iter()
                .find(|e| e.name == "FFiles" || e.name.starts_with("twres"))
            {
                anyhow::bail!(
                    "{} holds {}, which is not a stock recovery",
                    stock.display(),
                    e.name
                );
            }
            let read =
                |p: &PathBuf| std::fs::read(p).with_context(|| format!("read {}", p.display()));
            let device = skyward_config::DeviceConfig::load(&config)?;
            rd.replace(paths::RECOVERY, read(&binary)?)?;
            // Install scripts look for the commands a stock recovery lacks
            // among its programs, and its unzip there too, a link to ziptool
            // until it points here; the recovery binary is each of them.
            let (_, recovery) = paths::RECOVERY
                .rsplit_once('/')
                .expect("the recovery binary is in a folder");
            for command in paths::COMMANDS {
                rd.link(command, recovery)?;
            }
            rd.add(paths::SYSTEM_INIT, 0o755, read(&system_init)?)?;
            rd.add(paths::CONFIG, 0o644, read(&config)?)?;
            rd.add(paths::FONT, 0o644, read(&font)?)?;
            rd.add(paths::MONO, 0o644, read(&mono)?)?;
            rd.add(paths::MONO_LICENSE, 0o644, read(&mono_license)?)?;
            add_managers(&mut rd, managers.as_deref(), ksud.as_deref())?;
            // A stock ramdisk may run logd without any scheduling profiles,
            // and logd stops as soon as it cannot find the one it asks for.
            if rd.find(paths::TASK_PROFILES).is_none() {
                rd.add(paths::TASK_PROFILES, 0o644, TASK_PROFILES.to_vec())?;
            }
            rd.add(paths::MTP_RC, 0o644, MTP_RC.to_vec())?;
            let stock_props = &rd
                .find(paths::PROP_DEFAULT)
                .with_context(|| format!("{} is not in the ramdisk", paths::PROP_DEFAULT))?
                .data;
            let replace_props = device.usb.replace_stock_props;
            rd.replace(
                paths::PROP_DEFAULT,
                recovery_props(stock_props, replace_props),
            )?;
            img.ramdisk = rd.encode()?;
            let bytes = img.to_bytes()?;
            write(
                &out,
                &img,
                &avb::footed(&bytes, "recovery", size, &Sha256::digest(&bytes))?,
            )
        }
        Cmd::Stock { config, out } => {
            let stock = skyward_config::DeviceConfig::load(&config)?
                .stock
                .with_context(|| format!("{} names no stock build", config.display()))?;
            println!(
                "version={}\npackage={}\nrecovery={}",
                stock.version, stock.package, stock.recovery
            );
            match out {
                Some(out) => take_stock_recovery(&stock, &out),
                None => Ok(()),
            }
        }
        Cmd::Described {
            config,
            partitions,
            out,
        } => {
            let stock = skyward_config::DeviceConfig::load(&config)?
                .stock
                .with_context(|| format!("{} names no stock build", config.display()))?;
            let partitions = if partitions.is_empty() {
                skyward_programs::phone::PARTITIONS
                    .map(str::to_string)
                    .to_vec()
            } else {
                partitions
            };
            described::take(&stock.package, &partitions, &out)
        }
    }
}

/// The partition a recovery is made on, as a full update package names it.
const RECOVERY: &str = "recovery";

/// Take the recovery partition out of the stock build's full update package
/// on its server, reading only what that partition takes of it, and write it
/// to `out` once its SHA-256 is the one the configuration names.
fn take_stock_recovery(stock: &skyward_config::Stock, out: &Path) -> Result<()> {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).with_context(|| format!("make {}", parent.display()))?;
    // Taken out beside where it goes, so it is moved there whole.
    let work = tempfile::Builder::new()
        .prefix(".stock")
        .tempdir_in(parent)
        .with_context(|| format!("make a folder in {}", parent.display()))?;
    let payload = match unpayload::Payload::open_url(&stock.package) {
        Ok(payload) => payload,
        Err(e) if e.to_string().contains("no payload.bin") => {
            return take_block_recovery(stock, out);
        }
        Err(e) => return Err(e).with_context(|| format!("open {}", stock.package)),
    };
    let options = unpayload::ExtractOptions {
        output_dir: work.path().to_path_buf(),
        partitions: vec![RECOVERY.into()],
        ..Default::default()
    };
    let report = |event: unpayload::Event<'_>| match event {
        unpayload::Event::Started { partitions } => {
            for (name, bytes) in partitions {
                println!("taking {name} out of the package: {bytes} bytes");
            }
        }
        unpayload::Event::Extracted(image) => {
            println!("took {} out: {} bytes", image.partition, image.size)
        }
        unpayload::Event::Progress { .. } => {}
    };
    let taken = payload
        .extract(&options, &report)
        .with_context(|| format!("take {RECOVERY} out of {}", stock.package))?;
    let image = taken
        .iter()
        .find(|i| i.partition == RECOVERY)
        .with_context(|| format!("{} holds no {RECOVERY} partition", stock.package))?;
    let sum = hex::encode(
        image
            .sha256
            .as_deref()
            .context("the package's own sum of the image was not checked")?,
    );
    ensure!(
        sum == stock.recovery,
        "the {RECOVERY} partition in {} has the SHA-256 {sum}, where the configuration names {}",
        stock.package,
        stock.recovery
    );
    std::fs::rename(&image.path, out)
        .with_context(|| format!("move {} to {}", image.path.display(), out.display()))?;
    println!(
        "wrote {} ({} bytes), its SHA-256 the one the configuration names",
        out.display(),
        image.size
    );
    Ok(())
}

/// Take the recovery partition out of a block OTA package: the ZIP holds
/// `firmware-update/recovery.img` rather than a `payload.bin`.
fn take_block_recovery(stock: &skyward_config::Stock, out: &Path) -> Result<()> {
    println!(
        "taking {RECOVERY} out of the block package {}",
        stock.package
    );
    let bytes = remote::recovery(&stock.package, RECOVERY)?;
    let sum = hex::encode(Sha256::digest(&bytes));
    ensure!(
        sum == stock.recovery,
        "the {RECOVERY} image in {} has the SHA-256 {sum}, where the configuration names {}",
        stock.package,
        stock.recovery
    );
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).with_context(|| format!("make {}", parent.display()))?;
    }
    std::fs::write(out, &bytes).with_context(|| format!("write {}", out.display()))?;
    println!(
        "wrote {} ({} bytes), its SHA-256 the one the configuration names",
        out.display(),
        bytes.len()
    );
    Ok(())
}

/// The arm64 `libksud.so` a manager carries.
fn ksud(path: &Path) -> Result<Vec<u8>> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    ensure!(is_arm64_elf(&bytes), "{} is not an arm64 ELF", path.display());
    Ok(bytes)
}

/// The boot-patch arguments a manager's patcher answers, by the names the
/// pages know them by.
const MANAGER_FEATURES: [(&str, &[u8]); 6] = [
    ("allow-shell", b"allow-shell"),
    ("enable-adbd", b"enable-adbd"),
    ("block-module", b"block-module"),
    ("spoof-release", b"spoof-release"),
    ("spoof-version", b"spoof-version"),
    ("partition", b"target partition override"),
];

fn manager_features(patcher: &[u8]) -> Vec<String> {
    MANAGER_FEATURES
        .iter()
        .filter(|(_, flag)| contains(patcher, flag))
        .map(|(name, _)| (*name).to_string())
        .collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
}

/// Put each manager's patcher and optional app into the ramdisk, and the
/// list the pages read them from.
fn add_managers(rd: &mut Ramdisk, manifest: Option<&Path>, single: Option<&Path>) -> Result<()> {
    ensure!(manifest.is_none() || single.is_none(), "give --managers or --ksud, not both");
    let mut build = match manifest {
        Some(path) => skyward_config::managers::Managers::load(path)?,
        None => skyward_config::managers::Managers::default(),
    };
    if let Some(path) = single {
        build.list.push(skyward_config::managers::Manager {
            id: "kernelsu".into(),
            name: "KernelSU".into(),
            version: None,
            ksud: path.display().to_string(),
            features: Vec::new(),
        });
    }
    if build.list.is_empty() {
        return Ok(());
    }
    let base = manifest.and_then(Path::parent).unwrap_or_else(|| Path::new("."));
    let mut runtime = skyward_config::managers::Managers::default();
    let mut ids = std::collections::BTreeSet::new();
    for manager in build.list {
        let skyward_config::managers::Manager { id, name, version, ksud: patcher_at, .. } = manager;
        ensure!(manager_id(&id), "manager id {id:?} is not a safe name");
        ensure!(ids.insert(id.clone()), "manager id {id:?} is given more than once");
        ensure!(
            !name.trim().is_empty() && !name.contains('|') && !name.contains('\n') && !name.contains('\r'),
            "manager {id:?} has no usable name"
        );
        let patcher = ksud(&resolve(base, Path::new(&patcher_at)))?;
        let features = manager_features(&patcher);
        let ksud_at = format!("{}/{id}/ksud", paths::MANAGERS_DIR);
        rd.add(&ksud_at, 0o755, patcher)?;
        runtime.list.push(skyward_config::managers::Manager {
            id,
            name,
            version,
            ksud: ksud_at,
            features,
        });
    }
    let text = toml::to_string(&runtime).context("write the managers the recovery carries")?;
    rd.add(paths::MANAGERS, 0o644, text.into_bytes())?;
    Ok(())
}

fn manager_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn resolve(base: &Path, path: &Path) -> PathBuf {
    match path.is_absolute() {
        true => path.to_path_buf(),
        false => base.join(path),
    }
}

/// Whether `bytes` is a 64-bit little-endian ELF for AArch64.
fn is_arm64_elf(bytes: &[u8]) -> bool {
    bytes.len() >= 64
        && &bytes[..4] == b"\x7fELF"
        && bytes[4] == 2
        && bytes[5] == 1
        && u16::from_le_bytes([bytes[18], bytes[19]]) == 0xb7
}

/// The size of the partition `stock` fills: all of it, as the phone and a
/// full update package hold it, which its AVB footer ends.
fn partition_size(stock: &Path) -> Result<usize> {
    let mut file = File::open(stock).with_context(|| format!("open {}", stock.display()))?;
    let size = file
        .metadata()
        .with_context(|| format!("stat {}", stock.display()))?
        .len();
    let mut magic = [0u8; 4];
    if size >= 64 {
        file.seek(SeekFrom::Start(size - 64))
            .with_context(|| format!("seek in {}", stock.display()))?;
        file.read_exact(&mut magic)
            .with_context(|| format!("read {}", stock.display()))?;
    }
    ensure!(
        &magic == b"AVBf",
        "{} does not end in an AVB footer; give the whole recovery partition, as the phone or a full update package holds it",
        stock.display()
    );
    Ok(usize::try_from(size)?)
}

/// What a recovery image says about the build it is: the version and patch
/// levels of its own ramdisk's system and vendor partition, which are older
/// than those installed beside it whenever the phone has taken an update.
/// The phone's secure services read these to tell the secure world which
/// build is running, and keys the installed system made are refused when
/// they say the wrong one, so they are left out here for the recovery to
/// fill in from the installed system once it has that mounted.
const BUILD_VERSION: [&str; 3] = [
    "ro.build.version.release",
    "ro.build.version.security_patch",
    "ro.vendor.build.security_patch",
];

/// The properties the recovery sets for itself rather than taking from the
/// stock recovery's file, where an init that keeps its first line would
/// otherwise leave the stock values in place.
const RECOVERY_PROPS: [&str; 4] = [
    "ro.secure",
    "ro.adb.secure",
    "ro.debuggable",
    "ro.ota.allow_downgrade",
];

/// The scheduling profiles a recovery's programs look up by name. A
/// recovery's cgroup setup mounts no controllers, so of all a system's
/// profiles do, only the timer slack applies here.
const TASK_PROFILES: &[u8] = include_bytes!("task_profiles.json");

/// The init rules that give the USB port file transfer beside adb, which a
/// stock recovery does not offer.
const MTP_RC: &[u8] = include_bytes!("mtp.rc");

/// A property file without the lines that set any of `names`.
fn without(props: &[u8], names: &[&str]) -> Vec<u8> {
    let mut out = Vec::with_capacity(props.len());
    for line in props.split_inclusive(|b| *b == b'\n') {
        let key = line.split(|b| *b == b'=').next().unwrap_or_default();
        if !names.iter().any(|n| n.as_bytes() == key) {
            out.extend_from_slice(line);
        }
    }
    out
}

/// The recovery's property file. On an unlocked device adbd keeps root when
/// ro.secure is 0 and lets any computer in without authorization when
/// ro.adb.secure is 0; a stock recovery's file names both already. A phone
/// whose init keeps the first line rather than the last has the stock lines
/// taken out first; on the others they stay and the values follow, as they
/// always have. update_engine refuses a package built before the recovery
/// itself unless both of the last two are set; the recovery checks packages
/// against the installed system instead.
fn recovery_props(stock: &[u8], replace: bool) -> Vec<u8> {
    let mut props = without(stock, &BUILD_VERSION);
    if replace {
        props = without(&props, &RECOVERY_PROPS);
    }
    props.extend_from_slice(
        b"\nro.secure=0\nro.adb.secure=0\nro.debuggable=1\nro.ota.allow_downgrade=true\n",
    );
    props
}

/// Write `bytes`, the image `img` makes, to `out`.
fn write(out: &Path, img: &BootImage, bytes: &[u8]) -> Result<()> {
    std::fs::write(out, bytes).with_context(|| format!("write {}", out.display()))?;
    println!(
        "wrote {} ({} bytes kernel, {} bytes ramdisk, {} bytes in all)",
        out.display(),
        img.kernel.len(),
        img.ramdisk.len(),
        bytes.len()
    );
    Ok(())
}

fn list(image: &Path) -> Result<()> {
    let img = BootImage::read(image)?;
    let h = &img.header;
    println!(
        "header v{}  kernel {} bytes  ramdisk {} bytes  {:?}",
        h.header_version(),
        img.kernel.len(),
        img.ramdisk.len(),
        h.osversionpatch()
    );
    if img.ramdisk.is_empty() {
        return Ok(());
    }
    let rd = Ramdisk::decode(&img.ramdisk)?;
    for e in &rd.entries {
        println!(
            "{:06o} {:>5}:{:<5} {:>10}  {}",
            e.mode,
            e.uid,
            e.gid,
            e.data.len(),
            e.name
        );
    }
    println!("{} entries", rd.entries.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_that_set_a_name_are_the_only_ones_left_out() {
        let props = b"ro.build.id=TQ\nro.build.version.release=16\nro.build.version.release_or_codename=16\nro.product.name=PD2254\n\
ro.vendor.build.security_patch=2026-10-01\nro.vendor.build.security_patch_level=1\n";
        let out = without(props, &BUILD_VERSION);
        let text = String::from_utf8(out).expect("property files are text");
        assert!(!text.contains("ro.build.version.release=16"));
        assert!(
            !text.contains("ro.vendor.build.security_patch=2026-10-01"),
            "the vendor partition's patch level is left out too"
        );
        assert!(
            text.contains("ro.build.version.release_or_codename=16"),
            "a longer name is left alone"
        );
        assert!(
            text.contains("ro.vendor.build.security_patch_level=1"),
            "a longer name is left alone"
        );
        assert!(text.contains("ro.build.id=TQ") && text.contains("ro.product.name=PD2254"));
    }

    #[test]
    fn the_recovery_properties_replace_the_stock_ones_rather_than_follow_them() {
        let props = b"ro.secure=1\nro.adb.secure=1\nro.debuggable=0\nro.ota.allow_downgrade=false\nro.product.name=PD2254\n";
        let out = without(props, &[&BUILD_VERSION[..], &RECOVERY_PROPS[..]].concat());
        let text = String::from_utf8(out).expect("property files are text");
        for line in [
            "ro.secure=",
            "ro.adb.secure=",
            "ro.debuggable=",
            "ro.ota.allow_downgrade=",
        ] {
            assert!(
                !text.contains(line),
                "{line} is left for the pack to set alone"
            );
        }
        assert!(text.contains("ro.product.name=PD2254"));
    }

    #[test]
    fn a_phone_that_sets_its_port_up_gets_the_stock_lines_taken_out_and_the_others_do_not() {
        let stock = b"ro.secure=1\nro.adb.secure=1\nro.debuggable=0\n";
        let kept =
            String::from_utf8(recovery_props(stock, false)).expect("property files are text");
        assert_eq!(
            kept.matches("ro.secure=").count(),
            2,
            "the stock line stays and the recovery value follows it"
        );
        let own = String::from_utf8(recovery_props(stock, true)).expect("property files are text");
        assert_eq!(
            own.matches("ro.secure=").count(),
            1,
            "the stock line is taken out first"
        );
        assert!(own.contains("ro.secure=0") && own.contains("ro.debuggable=1"));
    }

    #[test]
    fn the_profiles_name_all_the_recovery_asks_for() {
        let profiles: serde_json::Value =
            serde_json::from_slice(TASK_PROFILES).expect("the profiles are JSON");
        let names = |key: &str| -> Vec<String> {
            profiles[key]
                .as_array()
                .expect("a list")
                .iter()
                .map(|p| p["Name"].as_str().expect("a name").to_string())
                .collect()
        };
        let (plain, aggregate) = (names("Profiles"), names("AggregateProfiles"));
        // What libprocessgroup asks for when a program sets its scheduling
        // policy, and what the recovery's own init scripts give logd.
        let asked = [
            "SCHED_SP_DEFAULT",
            "SCHED_SP_BACKGROUND",
            "SCHED_SP_FOREGROUND",
            "SCHED_SP_TOP_APP",
            "SCHED_SP_SYSTEM",
            "SCHED_SP_RT_APP",
            "CPUSET_SP_DEFAULT",
            "CPUSET_SP_BACKGROUND",
            "CPUSET_SP_FOREGROUND",
            "CPUSET_SP_TOP_APP",
            "CPUSET_SP_SYSTEM",
            "CPUSET_SP_RESTRICTED",
            "BlkIOBackground",
            "BlkIOForeground",
            "ServiceCapacityLow",
        ];
        for name in asked {
            assert!(
                plain.iter().chain(&aggregate).any(|n| n == name),
                "{name} is missing"
            );
        }
        for a in profiles["AggregateProfiles"].as_array().expect("a list") {
            for part in a["Profiles"].as_array().expect("a list") {
                let part = part.as_str().expect("a name");
                assert!(
                    plain.iter().any(|n| n == part),
                    "{} is made of {part}, which is not a profile",
                    a["Name"]
                );
            }
        }
    }

    #[test]
    fn the_partition_is_as_large_as_a_stock_image_ending_in_its_footer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recovery.img");
        let mut whole = vec![0u8; 8192];
        whole[8192 - 64..8192 - 60].copy_from_slice(b"AVBf");
        std::fs::write(&path, &whole).unwrap();
        assert_eq!(partition_size(&path).unwrap(), 8192);
        std::fs::write(&path, &whole[..8000]).unwrap();
        assert!(
            partition_size(&path).is_err(),
            "an image cut short of its partition's end"
        );
        std::fs::write(&path, b"AVBf").unwrap();
        assert!(
            partition_size(&path).is_err(),
            "too short to end in a footer"
        );
    }

    #[test]
    fn a_file_without_a_last_newline_keeps_its_last_line() {
        let out = without(b"a=1\nro.build.version.release=13", &BUILD_VERSION);
        assert_eq!(out, b"a=1\n");
        let kept = without(b"a=1\nb=2", &BUILD_VERSION);
        assert_eq!(kept, b"a=1\nb=2");
    }

    fn arm64_elf() -> Vec<u8> {
        let mut bytes = vec![0u8; 64];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[5] = 1;
        bytes[18..20].copy_from_slice(&0xb7u16.to_le_bytes());
        bytes
    }

    #[test]
    fn an_arm64_patcher_is_taken_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("libksud.so");
        let elf = arm64_elf();
        std::fs::write(&path, &elf).unwrap();
        assert_eq!(ksud(&path).unwrap(), elf);
    }

    #[test]
    fn a_patcher_that_is_not_an_arm64_elf_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("libksud.so");
        std::fs::write(&path, b"plain text").unwrap();
        assert!(ksud(&path).is_err());
    }

    fn patcher_elf() -> Vec<u8> {
        let mut bytes = arm64_elf();
        bytes.extend_from_slice(b"\0allow-shell\0enable-adbd\0block-module\0target partition override\0");
        bytes
    }

    fn empty_ramdisk() -> Ramdisk {
        Ramdisk { entries: Vec::new() }
    }

    #[test]
    fn managers_are_laid_out_with_the_flags_their_patchers_answer() {
        let dir = tempfile::tempdir().unwrap();
        let patcher = dir.path().join("libksud.so");
        std::fs::write(&patcher, patcher_elf()).unwrap();
        let manifest = dir.path().join("managers.toml");
        std::fs::write(
            &manifest,
            "[[manager]]\nid = \"kernelsu\"\nname = \"KernelSU\"\nversion = \"3.3.1\"\nksud = \"libksud.so\"\n",
        )
        .unwrap();
        let mut rd = empty_ramdisk();
        add_managers(&mut rd, Some(&manifest), None).unwrap();
        let entry = rd.find("skyward/managers/kernelsu/ksud").unwrap();
        assert_eq!(entry.mode & 0o777, 0o755);
        assert_eq!(entry.data, patcher_elf());
        let text = std::str::from_utf8(&rd.find(paths::MANAGERS).unwrap().data).unwrap();
        let managers = skyward_config::managers::Managers::parse(text).unwrap();
        let manager = &managers.list[0];
        assert_eq!(manager.ksud, "skyward/managers/kernelsu/ksud");
        assert_eq!(manager.version.as_deref(), Some("3.3.1"));
        assert!(manager.supports("allow-shell") && manager.supports("partition"));
        assert!(!manager.supports("spoof-release"));
    }

    #[test]
    fn an_unsafe_or_repeated_manager_id_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("libksud.so"), patcher_elf()).unwrap();
        let manifest = dir.path().join("managers.toml");
        std::fs::write(
            &manifest,
            "[[manager]]\nid = \"../evil\"\nname = \"Bad\"\nksud = \"libksud.so\"\n",
        )
        .unwrap();
        assert!(add_managers(&mut empty_ramdisk(), Some(&manifest), None).is_err());
        std::fs::write(
            &manifest,
            "[[manager]]\nid = \"same\"\nname = \"One\"\nksud = \"libksud.so\"\n\
             [[manager]]\nid = \"same\"\nname = \"Two\"\nksud = \"libksud.so\"\n",
        )
        .unwrap();
        assert!(add_managers(&mut empty_ramdisk(), Some(&manifest), None).is_err());
    }

    #[test]
    fn a_manifest_and_a_single_patcher_are_not_given_together() {
        assert!(add_managers(&mut empty_ramdisk(), Some(Path::new("m.toml")), Some(Path::new("k"))).is_err());
    }

    #[test]
    fn only_a_64_bit_little_endian_aarch64_elf_is_accepted() {
        let elf = arm64_elf();
        assert!(is_arm64_elf(&elf));
        let mut other = elf.clone();
        other[4] = 1;
        assert!(!is_arm64_elf(&other), "a 32-bit ELF is not accepted");
        let mut other = elf.clone();
        other[5] = 2;
        assert!(!is_arm64_elf(&other), "a big-endian ELF is not accepted");
        let mut other = elf.clone();
        other[18..20].copy_from_slice(&0x3eu16.to_le_bytes());
        assert!(!is_arm64_elf(&other), "another machine is not accepted");
        assert!(!is_arm64_elf(b"\x7fELF"));
    }
}
