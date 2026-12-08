//! A minimal DNS client (A and AAAA over UDP), used on Android when the
//! system's resolver gives no answer. Some phones refuse name lookups from
//! programs an app starts, while plain sockets still work.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

const TYPE_A: u16 = 1;
const TYPE_AAAA: u16 = 28;

/// Public resolvers tried after the network's own DNS servers.
pub const PUBLIC_SERVERS: [&str; 4] = ["1.1.1.1", "8.8.8.8", "9.9.9.9", "2606:4700:4700::1111"];

/// DNS servers to ask: those in `list` (comma separated, e.g. from the
/// Android app), then public ones. Duplicates are dropped.
pub fn servers(list: &str) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = Vec::new();
    for s in list.split(',').map(str::trim).filter(|s| !s.is_empty()).chain(PUBLIC_SERVERS) {
        // Link-local IPv6 servers carry a %scope that SocketAddr can't take: skip them.
        if let Ok(ip) = s.parse::<IpAddr>() {
            let addr = SocketAddr::new(ip, 53);
            if !out.contains(&addr) {
                out.push(addr);
            }
        }
    }
    out
}

/// Look `host` up: IPv4 addresses, else IPv6. Servers are asked in order,
/// each starting a moment after the previous one unless it already answered,
/// so one slow or silent server doesn't hold up the lookup.
pub async fn lookup(host: &str, servers: &[SocketAddr]) -> io::Result<Vec<IpAddr>> {
    use futures_util::stream::{FuturesUnordered, StreamExt};
    let mut pending: FuturesUnordered<_> = servers
        .iter()
        .enumerate()
        .map(|(i, &server)| async move {
            tokio::time::sleep(STAGGER * i as u32).await;
            lookup_on(server, host).await
        })
        .collect();
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no DNS server to ask");
    while let Some(result) = pending.next().await {
        match result {
            Ok(ips) => return Ok(ips),
            // "Not permitted" from the first server says the most: keep it.
            Err(e) if last.kind() == io::ErrorKind::PermissionDenied || last.raw_os_error() == Some(1) => drop(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

const STAGGER: Duration = Duration::from_millis(300);

async fn lookup_on(server: SocketAddr, host: &str) -> io::Result<Vec<IpAddr>> {
    let v4 = query(server, host, TYPE_A).await?;
    if !v4.is_empty() {
        return Ok(v4);
    }
    let v6 = query(server, host, TYPE_AAAA).await?;
    if v6.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{server} has no address for {host}")));
    }
    Ok(v6)
}

async fn query(server: SocketAddr, host: &str, qtype: u16) -> io::Result<Vec<IpAddr>> {
    let bind: SocketAddr = if server.is_ipv4() { (Ipv4Addr::UNSPECIFIED, 0).into() } else { (Ipv6Addr::UNSPECIFIED, 0).into() };
    let sock = tokio::net::UdpSocket::bind(bind).await?;
    sock.connect(server).await?;
    let id = query_id();
    sock.send(&build_query(id, host, qtype)?).await?;
    let mut buf = [0u8; 1500];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let n = tokio::time::timeout_at(deadline, sock.recv(&mut buf))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{server} did not answer")))??;
        // Ignore stray packets that don't answer this query.
        if let Some(ips) = parse_response(&buf[..n], id)? {
            return Ok(ips);
        }
    }
}

fn query_id() -> u16 {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    (nanos ^ (nanos >> 16)) as u16
}

fn build_query(id: u16, host: &str, qtype: u16) -> io::Result<Vec<u8>> {
    let mut p = Vec::with_capacity(32 + host.len());
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(&[0x01, 0x00]); // recursion desired
    p.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]); // one question
    for label in host.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("invalid host name {host}")));
        }
        p.push(label.len() as u8);
        p.extend_from_slice(label.as_bytes());
    }
    p.push(0);
    p.extend_from_slice(&qtype.to_be_bytes());
    p.extend_from_slice(&[0, 1]); // class IN
    Ok(p)
}

/// Addresses in a response to query `id`; None if the packet answers another
/// query. CNAME records are skipped: recursive servers add the final records.
fn parse_response(p: &[u8], id: u16) -> io::Result<Option<Vec<IpAddr>>> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "malformed DNS answer");
    if p.len() < 12 || u16::from_be_bytes([p[0], p[1]]) != id || p[2] & 0x80 == 0 {
        return Ok(None);
    }
    let rcode = p[3] & 0x0f;
    if rcode == 3 {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no such host"));
    }
    if rcode != 0 {
        return Err(io::Error::other(format!("DNS server error {rcode}")));
    }
    let qd = u16::from_be_bytes([p[4], p[5]]) as usize;
    let an = u16::from_be_bytes([p[6], p[7]]) as usize;
    let mut i = 12;
    for _ in 0..qd {
        i = skip_name(p, i).ok_or_else(bad)? + 4;
    }
    let mut ips = Vec::new();
    for _ in 0..an {
        i = skip_name(p, i).ok_or_else(bad)?;
        let head = p.get(i..i + 10).ok_or_else(bad)?;
        let rtype = u16::from_be_bytes([head[0], head[1]]);
        let len = u16::from_be_bytes([head[8], head[9]]) as usize;
        let data = p.get(i + 10..i + 10 + len).ok_or_else(bad)?;
        match (rtype, len) {
            (TYPE_A, 4) => ips.push(IpAddr::V4(Ipv4Addr::new(data[0], data[1], data[2], data[3]))),
            (TYPE_AAAA, 16) => {
                let b: [u8; 16] = data.try_into().map_err(|_| bad())?;
                ips.push(IpAddr::V6(Ipv6Addr::from(b)));
            }
            _ => {}
        }
        i += 10 + len;
    }
    Ok(Some(ips))
}

/// Index just past a (possibly compressed) name starting at `i`.
fn skip_name(p: &[u8], mut i: usize) -> Option<usize> {
    loop {
        let len = *p.get(i)?;
        if len == 0 {
            return Some(i + 1);
        }
        if len & 0xc0 == 0xc0 {
            return Some(i + 2);
        }
        i += 1 + len as usize;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_query() {
        let q = build_query(0x1234, "auth.tidal.com", TYPE_A).unwrap();
        assert_eq!(&q[..4], &[0x12, 0x34, 0x01, 0x00]);
        assert_eq!(&q[12..], b"\x04auth\x05tidal\x03com\x00\x00\x01\x00\x01");
        assert!(build_query(1, "bad..name", TYPE_A).is_err());
    }

    #[test]
    fn reads_answers_after_a_cname() {
        let mut p = build_query(7, "api.tidal.com", TYPE_A).unwrap();
        p[2] = 0x81; // response
        p[3] = 0x80;
        p[7] = 2; // two answers
                  // CNAME api.tidal.com -> x.cdn (name compressed to the question)
        p.extend_from_slice(&[0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 60, 0, 7, 1, b'x', 3, b'c', b'd', b'n', 0]);
        // A x.cdn -> 1.2.3.4
        let cname_target = (p.len() - 7) as u8;
        p.extend_from_slice(&[0xc0, cname_target, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 1, 2, 3, 4]);
        let ips = parse_response(&p, 7).unwrap().unwrap();
        assert_eq!(ips, vec![IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4))]);
        // Another query's answer is ignored.
        assert!(parse_response(&p, 8).unwrap().is_none());
    }

    #[test]
    fn reports_unknown_hosts() {
        let mut p = build_query(9, "nope.invalid", TYPE_A).unwrap();
        p[2] = 0x81;
        p[3] = 0x83;
        assert_eq!(parse_response(&p, 9).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn server_list_puts_the_network_first() {
        let s = servers("192.168.1.1, fe80::1%wlan0, 1.1.1.1");
        assert_eq!(s[0], "192.168.1.1:53".parse().unwrap());
        assert_eq!(s.iter().filter(|a| a.ip() == "1.1.1.1".parse::<IpAddr>().unwrap()).count(), 1);
        assert_eq!(s.len(), 1 + PUBLIC_SERVERS.len());
    }
}
