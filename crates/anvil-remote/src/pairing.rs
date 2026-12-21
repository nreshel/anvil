//! The link in the QR code, and the computer as the phone keeps it.
//!
//! `anvil://pair?v=1&name=Rod%27s%20Mac&port=47823&hosts=192.168.1.20,100.88.1.2&fp=<sha256>&code=<one-time>`
//!
//! `fp` is the computer's certificate: the phone talks only to the computer
//! that has it, whatever network it's on. `code` is good once, for ten
//! minutes: a photo of the QR code later on pairs nothing.

use serde::{Deserialize, Serialize};

use crate::{RemoteError, protocol::VERSION};

/// Where Anvil listens unless you choose another port.
pub const PORT: u16 = 47823;

/// What the QR code says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub computer: String,
    pub hosts: Vec<String>,
    pub port: u16,
    /// Hex sha-256 of its certificate.
    pub fingerprint: String,
    pub code: String,
}

/// A computer the phone paired with: how to reach it, and its key there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    pub name: String,
    pub hosts: Vec<String>,
    pub port: u16,
    pub fingerprint: String,
    pub key: String,
}

impl Link {
    pub fn to_url(&self) -> String {
        format!(
            "anvil://pair?v={VERSION}&name={}&port={}&hosts={}&fp={}&code={}",
            escape(&self.computer),
            self.port,
            self.hosts
                .iter()
                .map(|host| escape(host))
                .collect::<Vec<_>>()
                .join(","),
            self.fingerprint,
            self.code,
        )
    }

    pub fn parse(url: &str) -> Result<Self, RemoteError> {
        let wrong =
            || RemoteError::Link("That isn't a pairing link from Anvil on a computer.".into());
        let query = url.trim().strip_prefix("anvil://pair?").ok_or_else(wrong)?;
        let (mut name, mut port, mut hosts, mut fingerprint, mut code, mut version) =
            (None, None, None, None, None, None);
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').ok_or_else(wrong)?;
            match key {
                "v" => version = value.parse::<u32>().ok(),
                "name" => name = Some(unescape(value).ok_or_else(wrong)?),
                "port" => port = value.parse::<u16>().ok(),
                "hosts" => {
                    hosts = Some(
                        value
                            .split(',')
                            .filter(|host| !host.is_empty())
                            .map(|host| unescape(host).ok_or_else(wrong))
                            .collect::<Result<Vec<_>, _>>()?,
                    );
                }
                "fp" => fingerprint = Some(value.to_ascii_lowercase()),
                "code" => code = Some(value.to_string()),
                _ => {}
            }
        }
        if version.is_some_and(|version| version > VERSION) {
            return Err(RemoteError::Link(
                "That computer has a newer Anvil: update the app to pair with it.".into(),
            ));
        }
        let link = Self {
            computer: name.ok_or_else(wrong)?,
            hosts: hosts.filter(|hosts| !hosts.is_empty()).ok_or_else(wrong)?,
            port: port.filter(|port| *port != 0).ok_or_else(wrong)?,
            fingerprint: fingerprint
                .filter(|fp| fp.len() == 64 && fp.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(wrong)?,
            code: code.filter(|code| !code.is_empty()).ok_or_else(wrong)?,
        };
        Ok(link)
    }
}

/// Letters, digits and `-._~` as they are; the rest as %XX.
fn escape(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn unescape(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'%' => {
                let hex = text.get(at + 1..at + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                at += 3;
            }
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            byte => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}
