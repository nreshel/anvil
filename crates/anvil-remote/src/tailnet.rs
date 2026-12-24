//! What Tailscale calls this computer (MagicDNS): `macbook.tail1234.ts.net`.
//! Away from home the phone finds it by that name, even once Tailscale has
//! given the computer another address.
//!
//! Tailscale answers DNS at one address on every computer that runs it, so
//! asking there who has this computer's address needs no `tailscale` command
//! and works the same on every system. With MagicDNS off nobody answers, and
//! the name wouldn't help either.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::UdpSocket;

/// Where Tailscale answers DNS, on the computer itself.
pub(crate) const RESOLVER: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::new(100, 100, 100, 100)), 53);

const PATIENCE: Duration = Duration::from_secs(2);
/// The record that says which name an address has.
const PTR: u16 = 12;
const INTERNET: u16 = 1;

/// 100.64.0.0/10: the addresses Tailscale gives out.
pub(crate) fn is_tailnet(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// The name `resolver` has for `ip`, without its last dot; None if it has
/// none or doesn't answer.
pub(crate) async fn name(ip: Ipv4Addr, resolver: SocketAddr) -> Option<String> {
    let id = u16::from_str_radix(&crate::tls::random(2).ok()?, 16).ok()?;
    let ask = async {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
        // Only its answers are let in.
        socket.connect(resolver).await?;
        socket.send(&question(id, ip)).await?;
        let mut answer = vec![0; 1500];
        let length = socket.recv(&mut answer).await?;
        answer.truncate(length);
        Ok::<_, std::io::Error>(answer)
    };
    match tokio::time::timeout(PATIENCE, ask).await {
        Ok(Ok(answer)) => read(&answer, id),
        Ok(Err(error)) => {
            tracing::debug!(%error, "Tailscale's DNS can't be asked");
            None
        }
        Err(_) => None,
    }
}

/// "Who has this address?", as DNS asks it.
fn question(id: u16, ip: Ipv4Addr) -> Vec<u8> {
    let mut asked = id.to_be_bytes().to_vec();
    // Recursion wanted; one question, nothing else.
    asked.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    let [a, b, c, d] = ip.octets().map(|part| part.to_string());
    for label in [&d, &c, &b, &a, "in-addr", "arpa"] {
        asked.push(u8::try_from(label.len()).unwrap_or(0));
        asked.extend(label.as_bytes());
    }
    asked.push(0);
    asked.extend(PTR.to_be_bytes());
    asked.extend(INTERNET.to_be_bytes());
    asked
}

/// The first name in the answer to question `id`.
fn read(answer: &[u8], id: u16) -> Option<String> {
    let number = |at: usize| {
        let bytes = answer.get(at..at + 2)?;
        Some(u16::from_be_bytes([bytes[0], bytes[1]]))
    };
    let flags = number(2)?;
    let (is_answer, failed) = (flags & 0x8000 != 0, flags & 0x000f != 0);
    if number(0)? != id || !is_answer || failed {
        return None;
    }
    let (questions, answers) = (number(4)?, number(6)?);
    let mut at = 12;
    for _ in 0..questions {
        at = labels(answer, at)?.1 + 4;
    }
    for _ in 0..answers {
        at = labels(answer, at)?.1;
        let (kind, length) = (number(at)?, usize::from(number(at + 8)?));
        at += 10;
        if kind == PTR {
            return hostname(&labels(answer, at)?.0);
        }
        at += length;
    }
    None
}

/// The labels of the name at `at`, and where what follows it starts. A name
/// may end in a pointer to the rest of it, earlier in the message.
fn labels(message: &[u8], mut at: usize) -> Option<(Vec<&[u8]>, usize)> {
    let mut found = Vec::new();
    let mut after = None;
    // Pointers in a circle would never end.
    for _ in 0..128 {
        let length = *message.get(at)?;
        match length {
            0 => return Some((found, after.unwrap_or(at + 1))),
            1..=63 => {
                let end = at + 1 + usize::from(length);
                found.push(message.get(at + 1..end)?);
                at = end;
            }
            0xc0.. => {
                let low = *message.get(at + 1)?;
                after.get_or_insert(at + 2);
                at = usize::from(length & 0x3f) << 8 | usize::from(low);
            }
            _ => return None,
        }
    }
    None
}

/// The labels as a name to connect to, if that's what they are.
fn hostname(labels: &[&[u8]]) -> Option<String> {
    let fine = |label: &&[u8]| {
        label
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
    };
    // One label alone is no name on Tailscale.
    if labels.len() < 2 || !labels.iter().all(fine) {
        return None;
    }
    let name = labels
        .iter()
        .map(|label| String::from_utf8_lossy(label).to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join(".");
    (name.len() <= 253).then_some(name)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const HERE: Ipv4Addr = Ipv4Addr::new(100, 88, 1, 2);

    /// An answer to `asked` with `name` for its address; the answer's own
    /// name points back at the question's, as DNS servers write it.
    fn answer(asked: &[u8], name: &[&str]) -> Vec<u8> {
        let mut said = asked.to_vec();
        said[2] = 0x81;
        said[3] = 0x80;
        said[7] = 1;
        said.extend([0xc0, 12]);
        said.extend(PTR.to_be_bytes());
        said.extend(INTERNET.to_be_bytes());
        said.extend(600_u32.to_be_bytes());
        let mut data = Vec::new();
        for label in name {
            data.push(u8::try_from(label.len()).unwrap());
            data.extend(label.as_bytes());
        }
        data.push(0);
        said.extend(u16::try_from(data.len()).unwrap().to_be_bytes());
        said.extend(data);
        said
    }

    #[test]
    fn the_name_is_read_from_an_answer_and_nothing_else() {
        let asked = question(7, HERE);
        let good = answer(&asked, &["Rods-MacBook", "tail1234", "ts", "net"]);
        assert_eq!(read(&good, 7).unwrap(), "rods-macbook.tail1234.ts.net");
        // Someone else's answer, the question itself, and "no such name".
        assert_eq!(read(&good, 8), None);
        assert_eq!(read(&asked, 7), None);
        let mut missing = good.clone();
        missing[3] |= 3;
        assert_eq!(read(&missing, 7), None);
        // Not a name to connect to.
        assert_eq!(read(&answer(&asked, &["a/b", "ts", "net"]), 7), None);
        assert_eq!(read(&answer(&asked, &["alone"]), 7), None);
        // Cut short anywhere, or pointing at itself: no panic, no name.
        for end in 0..good.len() {
            assert_eq!(read(&good[..end], 7), None, "{end}");
        }
        let mut circle = good;
        let at = asked.len();
        circle[at + 1] = u8::try_from(at).unwrap();
        assert_eq!(read(&circle, 7), None);
    }

    #[tokio::test]
    async fn the_resolver_is_asked_for_this_computers_address() {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let at = server.local_addr().unwrap();
        let resolver = tokio::spawn(async move {
            let mut asked = [0; 512];
            let (length, from) = server.recv_from(&mut asked).await.unwrap();
            let asked = &asked[..length];
            let said = answer(asked, &["mac", "tail1234", "ts", "net"]);
            server.send_to(&said, from).await.unwrap();
            asked.to_vec()
        });
        assert_eq!(name(HERE, at).await.unwrap(), "mac.tail1234.ts.net");
        let asked = resolver.await.unwrap();
        let address = b"\x012\x011\x0288\x03100\x07in-addr\x04arpa\0";
        assert_eq!(&asked[12..12 + address.len()], address);
    }

    #[test]
    fn tailscales_addresses_are_told_from_others() {
        assert!(is_tailnet(HERE));
        assert!(!is_tailnet(Ipv4Addr::new(100, 128, 0, 1)));
        assert!(!is_tailnet(Ipv4Addr::new(192, 168, 1, 20)));
    }
}
