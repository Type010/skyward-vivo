//! Asking vivo's own update server what the newest system is, using the
//! serial number and IMEI the phone leaves in reach.

use crate::identity::{self, Identity};
use anyhow::{Context, Result};
use skyward_config::DeviceConfig;
use skyward_net::http::{self, Servers};
use skyward_net::vivo_ota::{self, Patch, Query};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// What the update server is asked about this phone, with the IMEI the
/// phone leaves in reach where one is. `software` is the installed build
/// as the page shows it; where it is not known, the phone's property and
/// then the build the recovery was made on name it.
/// What the update server is asked about this phone. `software` is the
/// installed build as the page shows it; where it is not known, the
/// phone's property and then the build the recovery was made on name it.
pub fn query(config: &DeviceConfig, software: Option<&str>) -> Result<Query> {
    Ok(Query {
        model: config.device.codename.clone(),
        public_model: config
            .device
            .public_model
            .clone()
            .with_context(|| format!("{} does not name its open-market model", config.device.codename))?,
        software: installed(config, software)?,
        imei: String::new(),
    })
}

/// Ask what the newest system is for the phone `config` names. The serial
/// number read is returned too, for the page that shows it.
pub fn ask(config: &DeviceConfig, servers: Servers) -> Result<(Identity, Option<Patch>)> {
    let who = identity::read().unwrap_or_default();
    let query = query(config, None)?;
    let agent = http::agent(servers);
    let patch = vivo_ota::ask(&agent, &query)?;
    Ok((who, patch))
}

/// The installed build as the query names it: what `known` says where the
/// page read it, the phone's own property otherwise, and the build the
/// recovery was made on last.
fn installed(config: &DeviceConfig, known: Option<&str>) -> Result<String> {
    let build = known
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| skyward_sys::prop(&config.device.os_version_prop).filter(|value| !value.is_empty()))
        .or_else(|| config.stock.as_ref().map(|stock| stock.version.clone()))
        .context("the installed build is not named")?;
    Ok(vivo_ota::software(&build).to_string())
}

/// Print the identity and what the update server answers, and the address
/// the package is downloaded from.
pub fn print(config_path: &Path, dns: Vec<Ipv4Addr>) -> Result<()> {
    let config = DeviceConfig::load(config_path)?;
    let servers: Servers = Arc::new(Mutex::new(dns));
    let (who, patch) = ask(&config, servers.clone())?;
    println!("serial: {}", who.serial.as_deref().unwrap_or("(none)"));
    let Some(patch) = patch else {
        println!("newest: (none)");
        return Ok(());
    };
    println!("newest:  {}", patch.version);
    println!("name:    {}", patch.name);
    println!("size:    {}", patch.size);
    println!("sha256:  {}", patch.sha256);
    println!("detail:  {}", patch.detail_url);
    let agent = http::agent(servers);
    println!("download: {}", vivo_ota::download(&agent, &patch)?);
    let _ = skyward_sys::kmsg(&format!("vivo's update server named {}", patch.version));
    Ok(())
}
