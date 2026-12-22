//! LAN UDP discovery packets (`RCD1`, port 47821).

use std::{
    collections::BTreeMap,
    future::poll_fn,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    task::Poll,
    time::{Duration, Instant},
};

use anyhow::Result;
use iroh::Endpoint;
use iroh_base::PublicKey;
use tokio::{io::ReadBuf, net::UdpSocket};

pub const PORT: u16 = 47821;
const MAGIC: &[u8; 4] = b"RCD1";
const QUERY: u8 = 1;
const ANSWER: u8 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub id: PublicKey,
    pub name: String,
    pub addr: SocketAddr,
    /// Optional trailing `proto::FORM_*` byte (`0` = unknown / legacy peer).
    pub form: u8,
}

pub fn query_packet(asker: &PublicKey) -> Vec<u8> {
    let mut v = MAGIC.to_vec();
    v.push(QUERY);
    v.extend_from_slice(asker.as_bytes());
    v
}

pub fn answer_packet(id: &PublicKey, port: u16, name: &str, form: u8) -> Vec<u8> {
    let mut v = MAGIC.to_vec();
    v.push(ANSWER);
    v.extend_from_slice(id.as_bytes());
    v.extend_from_slice(&port.to_be_bytes());
    let mut n = name.len().min(64);
    while !name.is_char_boundary(n) {
        n -= 1;
    }
    v.push(n as u8);
    v.extend_from_slice(&name.as_bytes()[..n]);
    if form != rc_proto::proto::FORM_UNKNOWN {
        v.push(form);
    }
    v
}

pub fn parse_answer(b: &[u8], from: SocketAddr) -> Option<Found> {
    let rest = b.strip_prefix(MAGIC)?.strip_prefix(&[ANSWER])?;
    let id: [u8; 32] = rest.get(..32)?.try_into().ok()?;
    let id = PublicKey::from_bytes(&id).ok()?;
    let port = u16::from_be_bytes(rest.get(32..34)?.try_into().ok()?);
    if port == 0 {
        return None;
    }
    let n = *rest.get(34)? as usize;
    let name = String::from_utf8_lossy(rest.get(35..35 + n)?).into_owned();
    let form = rest.get(35 + n).copied().unwrap_or(rc_proto::proto::FORM_UNKNOWN);
    Some(Found {
        id,
        name,
        addr: SocketAddr::new(from.ip(), port),
        form,
    })
}

/// A query, and who asked (`None` from versions that did not say).
pub fn parse_query(b: &[u8]) -> Option<Option<PublicKey>> {
    let rest = b.strip_prefix(MAGIC)?.strip_prefix(&[QUERY])?;
    let asker = rest
        .get(..32)
        .and_then(|k| PublicKey::from_bytes(k.try_into().ok()?).ok());
    Some(asker)
}

/// The IPv4 port an iroh endpoint is currently listening on (`0` if none).
pub fn iroh_v4_port(ep: &Endpoint) -> u16 {
    ep.bound_sockets()
        .iter()
        .find(|a| a.is_ipv4())
        .map_or(0, |a| a.port())
}

/// Answers `RCD1` LAN discovery queries on UDP port [`PORT`] until `ep` closes.
/// Calls `answer(asker)` per query; returning `Some((name, form))` sends a reply
/// carrying the endpoint's live IPv4 port.
///
/// Retries binding with bounded backoff until `ep` closes so transient port
/// contention (e.g. during `renew()` or service handoff) never permanently
/// disables LAN discovery for the lifetime of the process.
pub async fn respond_until_closed<F>(ep: Endpoint, answer: F) -> std::io::Result<()>
where
    F: Fn(Option<PublicKey>) -> Option<(String, u8)> + Send + Sync,
{
    let mut backoff = Duration::from_millis(300);
    let sock = loop {
        match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT)).await {
            Ok(s) => break s,
            Err(_) => {
                tokio::select! {
                    _ = ep.closed() => return Ok(()),
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(5));
            }
        }
    };
    respond_on_socket(sock, ep, answer).await;
    Ok(())
}

async fn respond_on_socket<F>(sock: UdpSocket, ep: Endpoint, answer: F)
where
    F: Fn(Option<PublicKey>) -> Option<(String, u8)> + Send + Sync,
{
    let id = ep.id();
    let mut buf = [0u8; 512];
    loop {
        let ev = tokio::select! {
            _ = ep.closed() => None,
            r = sock.recv_from(&mut buf) => Some(r),
        };
        match ev {
            None => return,
            Some(Ok((n, from))) => {
                let port = iroh_v4_port(&ep);
                if port != 0
                    && let Some(asker) = parse_query(&buf[..n])
                    && asker != Some(id)
                    && let Some((name, form)) = answer(asker)
                {
                    let _ = sock.send_to(&answer_packet(&id, port, &name, form), from).await;
                }
            }
            // Windows / Linux can report an earlier send's ICMP "port unreachable" here.
            Some(Err(_)) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// Broadcast a LAN discovery query on every `(local_ip, broadcast_ip)` interface
/// (bound to `local_ip:0` so Android/multi-homed policy routing sends each packet
/// out that interface, e.g. hotspot `ap0` instead of cellular) plus fallback
/// `extra_broadcasts` and `255.255.255.255`, then collect replies for `wait`.
pub async fn scan_ifaces(
    wait: Duration,
    me: &PublicKey,
    ifaces: &[(Ipv4Addr, Ipv4Addr)],
    extra_broadcasts: &[Ipv4Addr],
) -> Result<Vec<Found>> {
    let ranked: Vec<(Ipv4Addr, Ipv4Addr, u8)> = ifaces.iter().map(|&(ip, b)| (ip, b, 1)).collect();
    scan_ranked_ifaces(wait, me, &ranked, extra_broadcasts).await
}

/// Like [`scan_ifaces`], but attaches a lower-is-better priority `rank` to each
/// interface (e.g. `0` = physical with default gateway, `1` = physical/other,
/// `2` = virtual/VM adapter) so a faster virtual-adapter reply cannot shadow a
/// real physical LAN reply from the same device.
pub async fn scan_ranked_ifaces(
    wait: Duration,
    me: &PublicKey,
    ifaces: &[(Ipv4Addr, Ipv4Addr, u8)],
    extra_broadcasts: &[Ipv4Addr],
) -> Result<Vec<Found>> {
    scan_ranked_ifaces_port(wait, me, ifaces, extra_broadcasts, PORT, query_packet(me)).await
}

fn reply_rank(socket_rank: u8, from_ip: IpAddr) -> u8 {
    let base = match from_ip {
        IpAddr::V4(v4) if v4.is_link_local() => socket_rank.max(3),
        IpAddr::V6(v6) if v6.is_unicast_link_local() => socket_rank.max(3),
        _ => socket_rank,
    };
    if crate::select::egress_kind(SocketAddr::new(from_ip, PORT)) == crate::select::EgressKind::VirtualOverlay {
        base.max(2)
    } else {
        base
    }
}

fn record_found(found: &mut BTreeMap<PublicKey, (u8, Found)>, rank: u8, item: Found) {
    match found.get_mut(&item.id) {
        Some((prev_rank, prev)) => {
            if rank < *prev_rank {
                *prev_rank = rank;
                *prev = item;
            }
        }
        None => {
            found.insert(item.id, (rank, item));
        }
    }
}

async fn scan_ranked_ifaces_port(
    wait: Duration,
    me: &PublicKey,
    ifaces: &[(Ipv4Addr, Ipv4Addr, u8)],
    extra_broadcasts: &[Ipv4Addr],
    port: u16,
    q: Vec<u8>,
) -> Result<Vec<Found>> {
    let mut sockets: Vec<(UdpSocket, u8)> = Vec::with_capacity(ifaces.len() + 1);
    let mut mine: Vec<IpAddr> = Vec::with_capacity(ifaces.len());
    let mut covered_bcasts: Vec<Ipv4Addr> = Vec::with_capacity(ifaces.len());
    let mut seen_ifaces: Vec<(Ipv4Addr, Ipv4Addr)> = Vec::with_capacity(ifaces.len());
    let mut fallback_targets: Vec<Ipv4Addr> = Vec::new();

    for &(local, bcast, rank) in ifaces {
        if !seen_ifaces.contains(&(local, bcast)) {
            seen_ifaces.push((local, bcast));
        } else {
            continue;
        }
        let local_ip = IpAddr::V4(local);
        if !mine.contains(&local_ip) {
            mine.push(local_ip);
        }
        if let Ok(s) = UdpSocket::bind((local, 0)).await
            && s.set_broadcast(true).is_ok()
        {
            let directed = s.send_to(&q, (bcast, port)).await.is_ok();
            let limited = bcast != Ipv4Addr::BROADCAST
                && s.send_to(&q, (Ipv4Addr::BROADCAST, port)).await.is_ok();
            if directed && !covered_bcasts.contains(&bcast) {
                covered_bcasts.push(bcast);
            }
            if directed || limited {
                sockets.push((s, rank));
            }
        }
    }

    // A successful limited broadcast does not cover a failed directed one.
    for b in ifaces.iter().map(|&(_, b, _)| b).chain(extra_broadcasts.iter().copied()) {
        if !covered_bcasts.contains(&b) && !fallback_targets.contains(&b) {
            fallback_targets.push(b);
        }
    }
    if !fallback_targets.contains(&Ipv4Addr::BROADCAST) {
        fallback_targets.push(Ipv4Addr::BROADCAST);
    }

    match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await {
        Ok(wild) => {
            if let Err(e) = wild.set_broadcast(true) {
                if sockets.is_empty() {
                    return Err(e.into());
                }
            } else {
                let mut sent = false;
                let mut last_error = None;
                for t in fallback_targets {
                    match wild.send_to(&q, (t, port)).await {
                        Ok(_) => sent = true,
                        Err(e) => last_error = Some(e),
                    }
                }
                if sent {
                    sockets.push((wild, 2));
                } else if sockets.is_empty() {
                    return Err(last_error.expect("limited broadcast always attempted").into());
                }
            }
        }
        Err(e) if sockets.is_empty() => return Err(e.into()),
        Err(_) => {}
    }

    let mut found: BTreeMap<PublicKey, (u8, Found)> = BTreeMap::new();
    let end = Instant::now() + wait;
    let mut buf = [0u8; 512];
    let mut start = 0usize;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let n_socks = sockets.len();
        let recv = poll_fn(|cx| {
            let mut rb = ReadBuf::new(&mut buf);
            for i in 0..n_socks {
                let idx = (start + i) % n_socks;
                rb.clear();
                match sockets[idx].0.poll_recv_from(cx, &mut rb) {
                    Poll::Ready(Ok(from)) => {
                        let sock_rank = sockets[idx].1;
                        start = (idx + 1) % n_socks;
                        return Poll::Ready(Ok((rb.filled().len(), from, sock_rank)));
                    }
                    Poll::Ready(Err(e)) => {
                        start = (idx + 1) % n_socks;
                        return Poll::Ready(Err(e));
                    }
                    Poll::Pending => continue,
                }
            }
            Poll::Pending
        });
        match tokio::time::timeout(left, recv).await {
            Ok(Ok((n, from, sock_rank))) => {
                if let Some(f) = parse_answer(&buf[..n], from)
                    && !mine.contains(&from.ip())
                    && f.id != *me
                {
                    let rank = reply_rank(sock_rank, from.ip());
                    record_found(&mut found, rank, f);
                }
            }
            Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(20)).await,
            Err(_) => break,
        }
    }
    Ok(found.into_values().map(|(_, f)| f).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rc_proto::proto::{FORM_DESKTOP, FORM_LAPTOP, FORM_PHONE, FORM_UNKNOWN};

    #[test]
    fn answer_packet_round_trips_and_decodes_legacy() {
        let id = iroh_base::SecretKey::from_bytes(&[7u8; 32]).public();
        let from: SocketAddr = "192.168.1.20:55555".parse().unwrap();

        let legacy = answer_packet(&id, 12345, "书房", FORM_UNKNOWN);
        let with_form = answer_packet(&id, 12345, "书房", FORM_LAPTOP);
        assert_eq!(with_form.len(), legacy.len() + 1);
        assert_eq!(&with_form[..legacy.len()], &legacy[..]);

        let f_old = parse_answer(&legacy, from).unwrap();
        assert_eq!(f_old.id, id);
        assert_eq!(f_old.name, "书房");
        assert_eq!(f_old.addr, "192.168.1.20:12345".parse().unwrap());
        assert_eq!(f_old.form, FORM_UNKNOWN);

        let f_new = parse_answer(&with_form, from).unwrap();
        assert_eq!(f_new.form, FORM_LAPTOP);

        let f_desk = parse_answer(&answer_packet(&id, 12345, "PC", FORM_DESKTOP), from).unwrap();
        assert_eq!(f_desk.form, FORM_DESKTOP);

        let q = query_packet(&id);
        assert_eq!(parse_query(&q), Some(Some(id)));
        assert_eq!(parse_query(&q[..5]), Some(None));
        assert_eq!(parse_query(&with_form), None);
        assert_eq!(parse_answer(&q, from), None);
        assert_eq!(parse_answer(&answer_packet(&id, 0, "Zero", FORM_DESKTOP), from), None);
        assert_eq!(parse_answer(&answer_packet(&id, 12345, "Phone", FORM_PHONE), from).unwrap().form, FORM_PHONE);
    }

    #[test]
    fn no_successful_datagram_is_not_an_empty_scan() {
        let me = iroh_base::SecretKey::from_bytes(&[9; 32]).public();
        let local = Ipv4Addr::LOCALHOST;
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            // Oversized IPv4 datagrams fail at send even though socket setup succeeds.
            let scan = scan_ranked_ifaces_port(Duration::ZERO, &me, &[(local, local, 0)], &[local], PORT, vec![0; 65_536]).await;
            assert!(scan.is_err());
        });
    }

    #[test]
    fn ranked_discovery_prefers_physical_lan_over_virtual_and_link_local() {
        let id = iroh_base::SecretKey::from_bytes(&[9u8; 32]).public();
        let mut found = BTreeMap::new();

        // Virtual NIC reply arrives first (rank 2).
        let virt = Found {
            id,
            name: "Host".into(),
            addr: "172.24.0.2:50001".parse().unwrap(),
            form: FORM_DESKTOP,
        };
        record_found(&mut found, reply_rank(2, virt.addr.ip()), virt.clone());
        assert_eq!(found[&id].1.addr, virt.addr);

        // Link-local reply must not beat virtual/physical even on rank 0 socket.
        let ll = Found {
            id,
            name: "Host".into(),
            addr: "169.254.10.2:50001".parse().unwrap(),
            form: FORM_DESKTOP,
        };
        record_found(&mut found, reply_rank(0, ll.addr.ip()), ll);
        assert_eq!(found[&id].1.addr, virt.addr);

        // Physical LAN reply arrives later (rank 0) and must replace the virtual reply.
        let phys = Found {
            id,
            name: "Host".into(),
            addr: "192.168.1.50:50001".parse().unwrap(),
            form: FORM_DESKTOP,
        };
        record_found(&mut found, reply_rank(0, phys.addr.ip()), phys.clone());
        assert_eq!(found[&id].1.addr, phys.addr);

        // A subsequent worse-ranked reply must not overwrite physical LAN.
        record_found(&mut found, reply_rank(2, virt.addr.ip()), virt);
        assert_eq!(found[&id].1.addr, phys.addr);
    }
}
