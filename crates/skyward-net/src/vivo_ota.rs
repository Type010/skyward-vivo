//! vivo's own update server: the request the phone's updater sends, the
//! answer it gets, and the download link inside it. The request's query is
//! encrypted with the key the phone's updater carries, in an envelope of
//! its own; both are reproduced here so a recovery can ask without the
//! installed system.

use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use serde_json::Value;
use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

/// Where the newest system is asked for, and where the link it names is
/// turned into a download.
pub const LATEST: &str = "https://sysupgrade.vivo.com.cn/vgc/v2/getVgcAndPatch.do?";
pub const REDIRECT: &str = "https://sysupgrade.vivo.com.cn/pk/redirPost.do";
/// Where a package is kept when the redirect does not name an address.
pub const FILES: &str = "https://sysupdxdl.vivo.com.cn/upgrade/oem/files/";

/// The envelope's protocol version and the package kind this uses.
const PROTOCOL: u16 = 1;
const PACKAGE_AES: u8 = 5;

/// The token and key the updater uses, and the key version they belong to.
const PACKAGE: &str = "com.bbk.updater";
const KEY_VERSION: u16 = 2;
const KEY_HEX: &str = "836e75afddae728551ad22b2bae6ca57";
const IV_HEX: &str = "047cd76d65d3b28b4ccc2c0246681aa6";

/// What the phone is, as the updater describes it in its query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// The model's codename, such as PD2254.
    pub model: String,
    /// The model number the open-market package names, such as V2254A.
    pub public_model: String,
    /// The installed build without its V000L1 suffix, such as
    /// 16.5.17.1.W10.
    pub software: String,
    /// The first IMEI, or fifteen zeroes where none is in reach.
    pub imei: String,
}

/// The system the server says is newest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub version: String,
    /// The link that names where the package is kept, before it is turned
    /// into a download address.
    pub package_url: String,
    pub name: String,
    pub sha256: String,
    pub size: u64,
    pub detail_url: String,
    pub ota_type: String,
}

/// The installed build as the query names it: a build's own version,
/// without the model prefix and the `V000L1` suffix a package carries.
pub fn software(build: &str) -> &str {
    let rest = if let Some((_, rest)) = build.split_once("_A_") {
        rest
    } else if let Some((_, rest)) = build.split_once("_N_") {
        rest.split_once('_').map(|(_, rest)| rest).unwrap_or(rest)
    } else {
        build
    };
    rest.strip_suffix(".V000L1").unwrap_or(rest)
}

impl Query {
    /// The IMEI the query sends: one fifteen digits long, or zeroes.
    fn imei(&self) -> String {
        match self.imei.len() == 15 && self.imei.bytes().all(|b| b.is_ascii_digit()) {
            true => self.imei.clone(),
            false => "000000000000000".into(),
        }
    }

    /// The parameters the updater sends, in the order it sends them.
    fn params(&self) -> Vec<(&'static str, String)> {
        let (model, sw) = (&self.model, &self.software);
        let tagged = sw.contains(".W");
        let full_sw = match tagged {
            true => format!("{sw}.V000L1"),
            false => sw.clone(),
        };
        let full = match tagged {
            true => format!("{model}_A_{sw}.V000L1"),
            false => format!("{model}_A_{sw}"),
        };
        let long = match tagged {
            true => format!("{model}_N_{model}MA_{sw}.V000L1"),
            false => format!("{model}_N_{model}MA_{sw}"),
        };
        let imei = self.imei();
        vec![
            ("vgcNewActiveVer", String::new()),
            ("nt", "WIFI".into()),
            ("vgcSwVer", "1.1.1".into()),
            ("fullVer", full),
            ("emmcid", String::new()),
            ("sm1", "null".into()),
            ("sm2", "null".into()),
            ("model", model.clone()),
            ("hasVgc", "1".into()),
            ("vgcNewPassiveVer", String::new()),
            ("ch", "N".into()),
            ("gn", "0".into()),
            ("newActiveVer", String::new()),
            ("version", long),
            ("st2", "0".into()),
            ("cu", "N".into()),
            ("srm2", "0".into()),
            ("srm1", "0".into()),
            ("cy", "CN-ZH".into()),
            ("sn2", "null".into()),
            ("ne", "null".into()),
            ("sn1", "null".into()),
            ("public_model", self.public_model.clone()),
            ("newPassiveVer", String::new()),
            ("hwVer", format!("{model}MA")),
            ("swVer", full_sw),
            ("language", "zh_CN".into()),
            ("isMan", "1".into()),
            ("isFull", "1".into()),
            ("protocalversion", "1.0".into()),
            ("checkTrige", "MANUL".into()),
            ("isstlifeover", "false".into()),
            ("hwFingerprint", String::new()),
            ("vgcCu", "V000".into()),
            ("sf", "1".into()),
            ("si", "null".into()),
            ("dType", "phone".into()),
            ("s_n", "null".into()),
            ("elapsedtime", elapsed()),
            ("st1", "110000".into()),
            ("imei", imei),
            ("ms", "0".into()),
            ("mtype", "no".into()),
            ("radiotype", "L".into()),
        ]
    }
}

/// The official notes of an update: its headline, one group of lines for
/// each part of the system it changes, and what to note before installing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateDetail {
    pub head: String,
    pub sections: Vec<(String, Vec<String>)>,
    pub notice_title: String,
    pub notices: Vec<String>,
}

/// Ask for the notes of `patch`'s update, as the page the server names
/// shows them.
pub fn detail(agent: &ureq::Agent, patch: &Patch) -> Result<UpdateDetail> {
    let url = notes_url(&patch.detail_url).context("the update names no detail page")?;
    let mut response = agent
        .get(&url)
        .header("User-Agent", "okhttp/4.3.23")
        .call()
        .with_context(|| format!("ask {url}"))?;
    let status = response.status();
    let raw = response.body_mut().read_to_string().context("read the update notes")?;
    ensure!(status.is_success(), "the update notes answered {status}");
    let json: Value = serde_json::from_str(&raw).context("read the update notes as JSON")?;
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(clean).unwrap_or_default();
    let lines = |value: Option<&Value>| {
        value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(clean)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
    };
    let mut sections = Vec::new();
    for item in json.get("body").and_then(Value::as_array).into_iter().flatten() {
        let title = text(item.get("title"));
        let mut lines = lines(item.get("content"));
        if lines.is_empty() {
            lines = item
                .get("descContents")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|item| item.get("content").and_then(Value::as_str))
                .map(clean)
                .filter(|line| !line.is_empty())
                .collect();
        }
        if !title.is_empty() || !lines.is_empty() {
            sections.push((title, lines));
        }
    }
    let notices = json
        .pointer("/noticeTemplate/content/all")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(clean)
        .filter(|line| !line.is_empty())
        .collect();
    Ok(UpdateDetail {
        head: text(json.get("headContent")),
        sections,
        notice_title: text(json.pointer("/noticeTemplate/title")),
        notices,
    })
}

/// Where the notes of the detail page `page` are kept.
fn notes_url(page: &str) -> Option<String> {
    let path = page.split('?').next()?;
    let (folder, _) = path.rsplit_once('/')?;
    Some(format!("{folder}/data/CN.js"))
}

/// `text` without the tags of the markup it is written in, and with the
/// entities a page writes in its place.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut tag = false;
    for ch in text.chars() {
        match ch {
            '<' => tag = true,
            '>' => tag = false,
            _ if !tag => out.push(ch),
            _ => {}
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Ask the server for the newest system the phone may have. `None` where
/// the server says there is none.
pub fn ask(agent: &ureq::Agent, query: &Query) -> Result<Option<Patch>> {
    let params = query.params();
    let jvq = encrypt_query(&params)?;
    let body = format!("jvq_param={jvq}");
    let mut response = agent
        .post(LATEST)
        .header("Content-Type", "application/json; charset=utf-8")
        .header("User-Agent", "okhttp/4.3.23")
        .send(body.as_bytes())
        .with_context(|| format!("ask {LATEST}"))?;
    let status = response.status();
    let raw = response.body_mut().read_to_string().context("read the update answer")?;
    ensure!(status.is_success(), "the update server answered {status}");
    let answer = decrypt_response(&raw).with_context(|| format!("decrypt the answer of {LATEST}"))?;
    let json: Value = serde_json::from_str(&answer).context("read the update answer as JSON")?;
    let retcode = json.get("retcode").and_then(Value::as_i64).unwrap_or(-1);
    if retcode != 0 {
        let message = json.get("message").and_then(Value::as_str).unwrap_or_default();
        if message.contains("无更新") {
            return Ok(None);
        }
        bail!("the update server answered {retcode}: {message}");
    }
    let Some(patch) = json.pointer("/data/patch") else { return Ok(None) };
    let text = |name: &str| patch.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
    let size = patch.get("pkLen").and_then(Value::as_str).unwrap_or_default().parse().unwrap_or(0);
    let found = Patch {
        version: text("version"),
        package_url: text("pk"),
        name: text("pkName"),
        sha256: text("pkSha256"),
        size,
        detail_url: text("h5Url"),
        ota_type: text("otaType"),
    };
    ensure!(!found.name.is_empty(), "the update server named no package");
    ensure!(found.sha256.len() == 64, "the update server gave no SHA-256 of the package");
    Ok(Some(found))
}

/// The address the package is downloaded from. The redirect often answers
/// with nothing, in which case the package's own name gives it away.
pub fn download(agent: &ureq::Agent, patch: &Patch) -> Result<String> {
    if let Some(query) = patch.package_url.split_once('?').map(|(_, q)| q) {
        match redirect(agent, query) {
            Ok(url) if !url.is_empty() => return Ok(url),
            _ => {}
        }
    }
    let name = patch.name.trim().trim_start_matches('/');
    ensure!(!name.is_empty(), "the newest system names no package");
    Ok(format!("{FILES}{name}"))
}

/// Ask the redirect server where the package named by `query` is kept.
fn redirect(agent: &ureq::Agent, query: &str) -> Result<String> {
    let jvq = encrypt_bytes(query.as_bytes())?;
    let body = format!("jvq_param={jvq}");
    let mut response = agent
        .post(REDIRECT)
        .header("Content-Type", "application/json; charset=utf-8")
        .header("User-Agent", "okhttp/4.3.23")
        .send(body.as_bytes())
        .with_context(|| format!("ask {REDIRECT}"))?;
    let status = response.status();
    let raw = response.body_mut().read_to_string().context("read the redirect answer")?;
    ensure!(status.is_success(), "the redirect server answered {status}");
    let answer = decrypt_response(&raw).context("decrypt the redirect answer")?;
    let json: Value = serde_json::from_str(&answer).context("read the redirect answer as JSON")?;
    let url = json.get("data").and_then(Value::as_str).unwrap_or_default();
    Ok(url.replace("\\/", "/"))
}

/// Encrypt `params` as the updater's query, in the order they are given.
fn encrypt_query(params: &[(&str, String)]) -> Result<String> {
    let joined = params.iter().map(|(key, value)| format!("{}={}", quote(key), quote(value))).collect::<Vec<_>>().join("&");
    encrypt_bytes(quote(&joined).as_bytes())
}

/// The updater's envelope around `body`: its token, key version, package
/// kind, header length and CRC.
fn encrypt_bytes(body: &[u8]) -> Result<String> {
    let (key, iv) = key_and_iv()?;
    let encrypted = encrypt_cbc(&key, &iv, body);
    let token = format!("jnisgmain_v2@{PACKAGE}");
    let token = token.as_bytes();
    let header_len = token.len() + 16;
    let mut header = vec![0u8; header_len];
    header[0..2].copy_from_slice(&(header_len as u16).to_be_bytes());
    header[10..12].copy_from_slice(&PROTOCOL.to_be_bytes());
    header[12] = token.len() as u8;
    header[13..13 + token.len()].copy_from_slice(token);
    header[13 + token.len()..15 + token.len()].copy_from_slice(&KEY_VERSION.to_be_bytes());
    header[15 + token.len()] = PACKAGE_AES;
    let mut crc = crc32fast::Hasher::new();
    crc.update(&header[10..]);
    header[2..10].copy_from_slice(&(crc.finalize() as u64).to_be_bytes());
    header.extend_from_slice(&encrypted);
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(header))
}

/// Decrypt a response envelope, padding removed.
fn decrypt_response(text: &str) -> Result<String> {
    let decoded = unquote(text.trim());
    let raw = decode_base64(&decoded).context("read the answer's base64")?;
    ensure!(raw.len() >= 13, "the answer is too short for its envelope");
    let header_len = u16::from_be_bytes([raw[0], raw[1]]) as usize;
    ensure!(header_len <= raw.len(), "the answer's header is longer than the answer");
    let token_len = raw[12] as usize;
    ensure!(13 + token_len + 3 <= header_len, "the answer's token is too long");
    let key_version = u16::from_be_bytes([raw[13 + token_len], raw[14 + token_len]]);
    ensure!(key_version == KEY_VERSION, "the answer uses key version {key_version}");
    let (key, iv) = key_and_iv()?;
    let plain = decrypt_cbc(&key, &iv, &raw[header_len..])?;
    String::from_utf8(plain).context("the answer is not text")
}

/// AES-128-CBC with PKCS#7 padding, as the updater's own library writes it.
fn encrypt_cbc(key: &[u8; 16], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
    let cipher = aes::Aes128::new(key.into());
    let pad = 16 - plain.len() % 16;
    let mut data = plain.to_vec();
    data.resize(data.len() + pad, pad as u8);
    let mut chain = *iv;
    for chunk in data.as_chunks_mut::<16>().0 {
        for (byte, previous) in chunk.iter_mut().zip(chain) {
            *byte ^= previous;
        }
        cipher.encrypt_block(aes::cipher::Block::<aes::Aes128>::from_mut_slice(chunk));
        chain.copy_from_slice(chunk);
    }
    data
}

/// The inverse of [`encrypt_cbc`], checking the padding it removes.
fn decrypt_cbc(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    ensure!(!data.is_empty() && data.len().is_multiple_of(16), "the ciphertext is not whole blocks");
    let cipher = aes::Aes128::new(key.into());
    let mut plain = Vec::with_capacity(data.len());
    let mut chain = *iv;
    for chunk in data.as_chunks::<16>().0 {
        let mut block = aes::cipher::Block::<aes::Aes128>::clone_from_slice(chunk);
        cipher.decrypt_block(&mut block);
        plain.extend(block.iter().zip(chain).map(|(byte, previous)| byte ^ previous));
        chain.copy_from_slice(chunk);
    }
    let pad = *plain.last().expect("whole blocks are not empty") as usize;
    ensure!((1..=16).contains(&pad) && plain.len() >= pad, "the padding is not PKCS#7");
    ensure!(plain[plain.len() - pad..].iter().all(|byte| *byte as usize == pad), "the padding is not PKCS#7");
    plain.truncate(plain.len() - pad);
    Ok(plain)
}

/// The key and IV the updater's second key version uses.
fn key_and_iv() -> Result<([u8; 16], [u8; 16])> {
    let key = hex::decode(KEY_HEX).expect("the key is hex");
    let iv = hex::decode(IV_HEX).expect("the IV is hex");
    Ok((key.try_into().expect("the key is sixteen bytes"), iv.try_into().expect("the IV is sixteen bytes")))
}

/// A base64 alphabet of either kind, as the server mixes them, without
/// requiring the padding a URL would drop.
fn decode_base64(text: &str) -> Result<Vec<u8>> {
    let standard: String = text
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .collect();
    base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(standard.trim_end_matches('=').as_bytes())
        .context("the answer is not base64")
}

/// A value as Python's `quote` writes it: unreserved characters alone.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Undo `%XX`, as Python's `unquote` does; a plus stays a plus.
fn unquote(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_digit(bytes[i + 1]), hex_digit(bytes[i + 2]))
        {
            out.push(hi << 4 | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// A number the updater sends as a time, without needing a random source.
fn elapsed() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    (140_000 + (now.subsec_millis() as u64 % 80_000)).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_updater_key_encrypts_the_known_blocks() {
        let (key, iv) = key_and_iv().unwrap();
        assert_eq!(hex::encode(encrypt_cbc(&key, &iv, b"")), "c05fb858678c6d41e750106127b1be78");
        assert_eq!(
            hex::encode(encrypt_cbc(&key, &iv, b"AAAAAAAAAAAAAAAA")),
            "c709f50c02c605c6d2645f781008a9daa0633fa75c3f2f491617a3caf33f522a"
        );
    }

    #[test]
    fn a_build_is_named_as_the_query_names_it() {
        assert_eq!(software("PD2254_A_16.3.12.2.W10.V000L1"), "16.3.12.2.W10");
        assert_eq!(software("PD2254_N_PD2254MA_16.3.12.2.W10.V000L1"), "16.3.12.2.W10");
        assert_eq!(software("16.5.17.1.W10"), "16.5.17.1.W10");
    }

    #[test]
    fn the_envelope_round_trips() {
        let encrypted = encrypt_bytes(b"a query").unwrap();
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&encrypted).unwrap();
        let header_len = u16::from_be_bytes([decoded[0], decoded[1]]) as usize;
        assert_eq!(decoded.len(), header_len + 16, "one padded block follows the header");
        assert_eq!(decrypt_response(&quote(&encrypted)).unwrap(), "a query");
    }
}
