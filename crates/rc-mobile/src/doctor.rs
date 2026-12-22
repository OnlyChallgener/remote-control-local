//! Lightweight read-only network diagnostics for the Android controller.
//!
//! Combines Android's `ConnectivityManager` snapshot (passed as JSON from Kotlin)
//! with iroh's `net_report` (UDP / IPv6 / NAT / captive-portal / relay QAD probes)
//! and per-relay HTTPS `/ping` fallback probes.

use std::{net::Ipv4Addr, time::Instant};

use iroh::{RelayUrl, unstable_net_report::NetReport as IrohNetReport};
use rc_node::doctor::{
    self as probes, DnsAnomaly, OwnRelayProbe, PublicRelaySummary, RelayDiagnoseConfig,
    is_cgnat_v4,
};
use rc_proto::i18n::tr_for as tr;
use serde::{Deserialize, Serialize};

use crate::net_util;

/// Local network snapshot collected by Android's `ConnectivityManager` in Kotlin.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct AndroidNetInfo {
    /// `"wifi"`, `"cellular"`, `"ethernet"`, `"other"`, or `"none"`.
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub has_vpn: bool,
    /// True when the active VPN claims the default route (`0.0.0.0/0`, typical proxy VPN),
    /// false when it only installs subnet routes (typical virtual LAN like EasyTier/Tailscale).
    #[serde(default)]
    pub vpn_default_route: Option<bool>,
    #[serde(default)]
    pub has_internet: bool,
    #[serde(default)]
    pub local_v4: Vec<String>,
    #[serde(default)]
    pub local_v6: Vec<String>,
    #[serde(default)]
    pub device_model: String,
    #[serde(default)]
    pub android_version: String,
    #[serde(default)]
    pub app_version: String,
    /// Optional UI language (`"zh"` or `"en"`). Uses the app language when empty.
    #[serde(default)]
    pub lang: String,
    /// Optional platform identifier (`"iOS"`, `"iPadOS"`, or empty/`"Android"`).
    #[serde(default)]
    pub platform: String,
}

fn is_ios(env: &AndroidNetInfo) -> bool {
    matches!(env.platform.trim().to_ascii_lowercase().as_str(), "ios" | "ipados")
}

fn is_en(env: &AndroidNetInfo) -> bool {
    if env.lang.trim().is_empty() {
        rc_proto::i18n::is_english()
    } else {
        rc_proto::i18n::lang_is_english(&env.lang)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Info,
    Warn,
    Error,
}

impl Level {
    fn tag(self, en: bool) -> &'static str {
        match self {
            Level::Ok => tr(en, "正常", "OK"),
            Level::Info => tr(en, "信息", "Info"),
            Level::Warn => tr(en, "注意", "Warn"),
            Level::Error => tr(en, "异常", "Error"),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CheckItem {
    pub id: String,
    pub level: Level,
    pub title: String,
    pub value: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub level: Level,
    pub summary: String,
    pub elapsed_ms: u64,
    pub checks: Vec<CheckItem>,
    pub plain_text: String,
}

/// Runs network diagnostics for the Android controller.
pub async fn diagnose(env: AndroidNetInfo, own_relays: Vec<Vec<RelayUrl>>) -> DoctorReport {
    let started = Instant::now();
    let en = is_en(&env);

    // Fast path when Android reports no active internet-capable default network
    // (either offline or mid-switch while Wi-Fi/cellular is still CONNECTING).
    if !env.has_internet || env.transport == "none" {
        let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
        return build_report(
            &env,
            None,
            None,
            &[],
            &PublicRelaySummary::default(),
            false,
            elapsed_ms,
        );
    }

    rc_relay::tls::learn_all(own_relays.iter().flatten());
    let policy = rc_node::policy::DoctorPolicy::mobile();
    let pub_urls = if policy.include_public_relays {
        net_util::public_relays()
    } else {
        Vec::new()
    };
    let v6_detoured = net_util::ipv6_detour().is_some();

    let relay_diag = probes::diagnose_relays(
        &own_relays,
        &pub_urls,
        rc_relay::tls::ca(),
        RelayDiagnoseConfig {
            en,
            local_has_v6: !env.local_v6.is_empty(),
            v6_detoured,
            include_port_in_labels: false,
            short_public_names: true,
            check_split_exit: false,
            check_clock_skew: false,
        },
    )
    .await;

    let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
    build_report(
        &env,
        relay_diag.dns_anomaly.as_ref(),
        relay_diag.net_report.as_ref(),
        &relay_diag.own_probes,
        &relay_diag.public_summary,
        v6_detoured,
        elapsed_ms,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_report(
    env: &AndroidNetInfo,
    dns_anomaly: Option<&DnsAnomaly>,
    net_report: Option<&IrohNetReport>,
    own_probes: &[OwnRelayProbe],
    pub_summary: &PublicRelaySummary,
    v6_detoured: bool,
    elapsed_ms: u64,
) -> DoctorReport {
    let en = is_en(env);
    let fake_ip = match dns_anomaly {
        Some(DnsAnomaly::FakeIp { host, ip }) => Some((host.clone(), *ip)),
        _ => None,
    };
    let dns_sinkhole = match dns_anomaly {
        Some(DnsAnomaly::Sinkhole { host, ip }) => Some((host.clone(), *ip)),
        _ => None,
    };
    let mut checks = Vec::new();
    let transport_label = match env.transport.as_str() {
        "wifi" => "Wi-Fi",
        "cellular" => tr(en, "蜂窝数据", "Cellular"),
        "ethernet" => tr(en, "有线网络", "Ethernet"),
        "none" => tr(en, "未联网", "Offline"),
        _ => tr(en, "当前网络", "Network"),
    };

    // 1. Network transport & VPN / Fake-IP
    if !env.has_internet || env.transport == "none" {
        let (value, detail) = if env.transport != "none" && !env.has_internet {
            (
                if en {
                    format!("{transport_label} · Connecting")
                } else {
                    format!("{transport_label} · 正在连接")
                },
                if en {
                    format!("{transport_label} is still connecting; wait a few seconds and retry")
                } else {
                    format!("{transport_label}正在建立连接或尚未连通，请等待几秒网络稳定后重测")
                },
            )
        } else {
            (
                tr(en, "未联网", "Offline").into(),
                tr(
                    en,
                    "未检测到可用网络连接，请检查 Wi-Fi 或移动数据开关（刚切换网络时请稍等几秒重测）",
                    "No active internet connection detected. Check Wi-Fi or cellular data and retry.",
                )
                .into(),
            )
        };
        checks.push(CheckItem {
            id: "network".into(),
            level: Level::Error,
            title: tr(en, "当前网络", "Network").into(),
            value,
            detail,
        });
    } else if let Some((host, ip)) = &fake_ip {
        checks.push(CheckItem {
            id: "network".into(),
            level: Level::Warn,
            title: tr(en, "当前网络", "Network").into(),
            value: if en {
                format!("{transport_label} · Proxy/VPN")
            } else {
                format!("{transport_label} · 代理/VPN")
            },
            detail: if is_ios(env) {
                if en {
                    format!(
                        "Proxy Fake-IP detected ({host} -> {ip}); VPN may intercept UDP and break hole-punching. Add relay.n0.iroh.link, easytier.cn (and any self-hosted relay host) to DIRECT / Fake-IP skip rules in your proxy app."
                    )
                } else {
                    format!(
                        "检测到代理 Fake-IP（{host} → {ip}），VPN 可能接管 UDP 导致打洞失败；请在 Shadowrocket / Surge / Stash 等代理 App 中将 relay.n0.iroh.link、easytier.cn（及自建中转域名）加入直连 / Fake-IP 跳过列表，或切到规则模式"
                    )
                }
            } else if en {
                format!(
                    "Proxy Fake-IP detected ({host} -> {ip}); VPN may intercept UDP and break hole-punching. Bypass this app in your proxy app's split-tunneling settings."
                )
            } else {
                format!(
                    "检测到代理 Fake-IP（{host} → {ip}），VPN 可能接管 UDP 导致打洞失败；最简单零规则解法：在 Clash / v2rayNG / NekoBox 的「分应用代理」里把本应用设为绕过代理"
                )
            },
        });
    } else if env.has_vpn && env.vpn_default_route == Some(false) {
        checks.push(CheckItem {
            id: "network".into(),
            level: Level::Ok,
            title: tr(en, "当前网络", "Network").into(),
            value: if en {
                format!("{transport_label} · Virtual LAN")
            } else {
                format!("{transport_label} · 虚拟局域网")
            },
            detail: tr(
                en,
                "检测到分网段 VPN（如 EasyTier / Tailscale 虚拟局域网），未接管默认外网路由，同组设备可直接直连",
                "Subnet-only VPN detected (e.g. EasyTier / Tailscale); default internet route is unaffected and peers on the same virtual LAN can connect directly.",
            )
            .into(),
        });
    } else if env.has_vpn {
        checks.push(CheckItem {
            id: "network".into(),
            level: Level::Warn,
            title: tr(en, "当前网络", "Network").into(),
            value: if en {
                format!("{transport_label} · VPN On")
            } else {
                format!("{transport_label} · VPN 已开启")
            },
            detail: if is_ios(env) {
                tr(
                    en,
                    "检测到系统 VPN 正在运行，可能接管 UDP 流量或增加延迟；请在代理 App 中切换为规则模式，并将 relay.n0.iroh.link（及自建中转域名）设为 DIRECT，或临时关闭 VPN",
                    "System VPN is active and may intercept UDP or add latency. Switch your proxy app to Rule mode and set relay.n0.iroh.link (and any self-hosted relay host) to DIRECT, or pause the VPN.",
                )
                .into()
            } else {
                tr(
                    en,
                    "检测到系统 VPN 正在运行，可能接管 UDP 流量或增加延迟；最简单零规则解法：在代理 App 的「分应用代理」里把本应用加入绕过列表",
                    "System VPN is active and may intercept UDP or add latency. Bypass this app in your proxy app's split-tunneling list.",
                )
                .into()
            },
        });
    } else {
        let ip_hint = match (env.local_v4.first(), !env.local_v6.is_empty()) {
            (Some(v4), true) => if en {
                format!("Local IPv4 {v4} · Public IPv6")
            } else {
                format!("本地 IPv4 {v4} · 已获取公网 IPv6")
            },
            (Some(v4), false) => if en {
                format!("Local IPv4 {v4} · No public IPv6")
            } else {
                format!("本地 IPv4 {v4} · 无公网 IPv6")
            },
            (None, true) => tr(en, "纯 IPv6 网络环境", "IPv6-only network").into(),
            (None, false) => tr(en, "网络已连接", "Connected").into(),
        };
        checks.push(CheckItem {
            id: "network".into(),
            level: Level::Ok,
            title: tr(en, "当前网络", "Network").into(),
            value: transport_label.into(),
            detail: ip_hint,
        });
    }

    // Short-circuit remaining checks when offline or mid-switch.
    if !env.has_internet || env.transport == "none" {
        return finalize_report(env, dns_anomaly, net_report, own_probes, pub_summary, checks, elapsed_ms);
    }

    let any_own_ok = own_probes.iter().any(OwnRelayProbe::is_working);
    let any_https_ok = pub_summary.best_https.is_some()
        || own_probes.iter().any(|p| p.https_ms.is_some());

    if let Some((host, ip)) = &dns_sinkhole
        && (!ip.is_loopback() || !any_https_ok)
    {
        checks.push(CheckItem {
            id: "dns-sinkhole".into(),
            level: Level::Error,
            title: tr(en, "DNS 解析", "DNS").into(),
            value: tr(en, "疑似被拦截", "Blocked").into(),
            detail: if en {
                format!(
                    "Relay host {host} resolved to {ip}, often caused by AdGuard or router ad-blockers; allow this domain or disable Private DNS filtering."
                )
            } else {
                format!(
                    "中转域名 {host} 被解析到无效地址 {ip}，常见于 AdGuard / 路由器去广告插件拦截；请放行该域名或关闭私人 DNS 拦截"
                )
            },
        });
    }

    let has_local_v6 = !env.local_v6.is_empty();
    let is_virtual_lan_vpn = env.has_vpn && env.vpn_default_route == Some(false) && fake_ip.is_none();
    let vpn_active = (env.has_vpn && !is_virtual_lan_vpn) || fake_ip.is_some();
    let udp_v4 = net_report.is_some_and(|r| r.udp_v4);
    let udp_v6 = net_report.is_some_and(|r| r.udp_v6);
    let nat66 = net_report.and_then(|r| r.mapping_varies_by_dest_ipv6) == Some(true);

    // 2. IPv6
    if v6_detoured {
        checks.push(CheckItem {
            id: "ipv6".into(),
            level: Level::Warn,
            title: "IPv6".into(),
            value: tr(en, "已自动停用", "Disabled").into(),
            detail: tr(
                en,
                "检测到代理/VPN 接管了 IPv6，实际连接已自动停用 IPv6 直连",
                "Proxy/VPN is intercepting IPv6; IPv6 direct is automatically disabled.",
            )
            .into(),
        });
    } else if udp_v6 {
        if nat66 {
            checks.push(CheckItem {
                id: "ipv6".into(),
                level: Level::Warn,
                title: "IPv6".into(),
                value: tr(en, "受限 (NAT66)", "Limited (NAT66)").into(),
                detail: tr(
                    en,
                    "公网 IPv6 经过了路由器地址转换（NAT66），跨网直连打洞可能受限",
                    "Public IPv6 is behind NAT66; remote IPv6 hole-punching may be limited.",
                )
                .into(),
            });
        } else {
            let detail = if env.has_vpn && !has_local_v6 {
                tr(
                    en,
                    "当前经由 VPN 出口提供 IPv6，跨网可尝试 IPv6 直连",
                    "IPv6 provided via VPN; can try IPv6 direct.",
                )
            } else {
                tr(
                    en,
                    "公网 IPv6 可用，双方都有 IPv6 时可尝试直连",
                    "Public IPv6 available; can try IPv6 direct when both sides have it.",
                )
            };
            checks.push(CheckItem {
                id: "ipv6".into(),
                level: Level::Ok,
                title: "IPv6".into(),
                value: tr(en, "可用", "Available").into(),
                detail: detail.into(),
            });
        }
    } else if has_local_v6 {
        let mut detail = if vpn_active {
            tr(
                en,
                "本机有公网 IPv6，但 IPv6 探测未收到响应（可能被当前 VPN 或路由器拦截）",
                "Public IPv6 detected, but IPv6 probes got no response (likely blocked by VPN or router)",
            )
            .to_string()
        } else {
            tr(
                en,
                "本机有公网 IPv6，但 IPv6 探测未收到响应（常见于旁路由接管或路由器防火墙拦截）",
                "Public IPv6 detected, but IPv6 probes got no response (common with sidecar routers or strict firewalls)",
            )
            .to_string()
        };
        if udp_v4 {
            detail.push_str(tr(en, "，仍可尝试 IPv4 连接", "; IPv4 is still available."));
        }
        checks.push(CheckItem {
            id: "ipv6".into(),
            level: Level::Warn,
            title: "IPv6".into(),
            value: tr(en, "不通", "Unreachable").into(),
            detail,
        });
    } else {
        checks.push(CheckItem {
            id: "ipv6".into(),
            level: Level::Info,
            title: "IPv6".into(),
            value: tr(en, "未分配", "Not Assigned").into(),
            detail: tr(
                en,
                "当前网络未分配公网 IPv6，将优先尝试 IPv4 直连",
                "No public IPv6 on this network; will try IPv4 direct.",
            )
            .into(),
        });
    }

    // 3. Direct UDP hole-punching & NAT
    let nat_title = tr(en, "直连打洞", "Direct P2P");
    let captive = net_report.and_then(|r| r.captive_portal) == Some(true);
    if net_report.is_none() {
        checks.push(CheckItem {
            id: "nat".into(),
            level: if any_own_ok { Level::Warn } else { Level::Error },
            title: nat_title.into(),
            value: tr(en, "探测未完成", "Incomplete").into(),
            detail: tr(en, "网络探测未完成，请稍后重试", "Network probe did not complete; try again.").into(),
        });
    } else if !udp_v4 && !udp_v6 {
        if captive {
            checks.push(CheckItem {
                id: "nat".into(),
                level: Level::Error,
                title: nat_title.into(),
                value: tr(en, "需网页认证", "Captive Portal").into(),
                detail: tr(
                    en,
                    "当前 Wi-Fi 疑似处于网页认证状态（如校园网/酒店 Wi-Fi），请先打开浏览器完成登录",
                    "Wi-Fi may require captive portal sign-in. Open a browser to complete login.",
                )
                .into(),
            });
        } else if any_https_ok {
            let detail = if vpn_active {
                tr(
                    en,
                    "HTTPS 可通但 UDP 全部无响应，大概率是当前 VPN/代理未开启或拦截了 UDP 转发；建议将本应用加入代理分应用白名单",
                    "HTTPS works but UDP got no response; your VPN/proxy may not forward UDP. Bypass this app in split-tunneling.",
                )
            } else {
                tr(
                    en,
                    "HTTPS 可通但 UDP 探测全部超时（可能被拦截或跨境丢包），跨网直连可能受影响；可换网络重试或使用自建中转",
                    "HTTPS works but all UDP probes timed out (blocked or cross-border loss); remote direct may fail. Try another network or a private relay.",
                )
            };
            checks.push(CheckItem {
                id: "nat".into(),
                level: if any_own_ok { Level::Warn } else { Level::Error },
                title: nat_title.into(),
                value: tr(en, "UDP 超时", "UDP Timed Out").into(),
                detail: detail.into(),
            });
        } else {
            let detail = if vpn_active {
                tr(
                    en,
                    "未能连上任何探测节点，请检查当前 VPN 节点是否正常，或将本应用加入分应用白名单后重试",
                    "Could not reach any probe node. Check your VPN or bypass this app in split-tunneling and retry.",
                )
            } else {
                tr(
                    en,
                    "UDP 与 HTTPS 探测均未收到响应，请检查网络连接",
                    "Both UDP and HTTPS probes got no response. Check your network connection.",
                )
            };
            checks.push(CheckItem {
                id: "nat".into(),
                level: Level::Error,
                title: nat_title.into(),
                value: tr(en, "探测失败", "Probe Failed").into(),
                detail: detail.into(),
            });
        }
    } else if !udp_v4 && udp_v6 {
        let detail = if vpn_active {
            tr(
                en,
                "IPv4 UDP 探测无响应，可能是当前 VPN 仅放行了 IPv6；在代理 App 的「分应用代理」里绕过本应用后通常可恢复",
                "No IPv4 UDP response (VPN may only pass IPv6); bypassing this app in split-tunneling usually restores IPv4.",
            )
        } else if nat66 {
            tr(
                en,
                "IPv4 UDP 探测无响应，且当前 IPv6 存在 NAT66 限制，跨网直连可能受阻，建议使用自建中转",
                "No IPv4 UDP response and IPv6 is behind NAT66; remote direct may fail—consider a private relay.",
            )
        } else {
            tr(
                en,
                "IPv4 UDP 探测无响应；双方都有公网 IPv6 时可尝试 IPv6 直连，或使用自建中转",
                "No IPv4 UDP response; try IPv6 direct if both sides have public IPv6, or use a private relay.",
            )
        };
        checks.push(CheckItem {
            id: "nat".into(),
            level: Level::Warn,
            title: nat_title.into(),
            value: tr(en, "IPv4 受阻", "IPv4 Blocked").into(),
            detail: detail.into(),
        });
    } else {
        match net_report.and_then(|r| r.mapping_varies_by_dest_ipv4) {
            Some(false) => checks.push(CheckItem {
                id: "nat".into(),
                level: Level::Ok,
                title: nat_title.into(),
                value: tr(en, "锥形 NAT", "Cone NAT").into(),
                detail: tr(
                    en,
                    "IPv4 UDP 畅通，P2P 直连打洞成功率高",
                    "IPv4 UDP is open with high P2P hole-punching success.",
                )
                .into(),
            }),
            Some(true) => {
                let cgnat = !is_virtual_lan_vpn
                    && (env
                        .local_v4
                        .iter()
                        .filter_map(|s| s.parse::<Ipv4Addr>().ok())
                        .any(is_cgnat_v4)
                        || net_report
                            .and_then(|r| r.global_v4)
                            .is_some_and(|g| is_cgnat_v4(*g.ip())));
                let detail = if cgnat {
                    tr(
                        en,
                        "检测到运营商 CGNAT（100.64.0.0/10）叠加对称 NAT；若电脑端也是严格 NAT，IPv4 直连容易失败，建议使用双方可用的 IPv6、虚拟局域网或自建中转",
                        "Carrier CGNAT (100.64.0.0/10) with symmetric NAT; IPv4 direct may fail if the computer is also behind strict NAT. Use IPv6 on both ends, a virtual LAN, or a private relay.",
                    )
                } else {
                    tr(
                        en,
                        "蜂窝网络或部分路由器常见；若电脑端也是对称型 NAT，IPv4 直连可能失败，建议双方开启 IPv6、使用虚拟局域网或自建中转",
                        "Common on cellular or some routers; IPv4 direct may fail if the computer also uses symmetric NAT. Use IPv6 on both ends, a virtual LAN, or a private relay.",
                    )
                };
                checks.push(CheckItem {
                    id: "nat".into(),
                    level: Level::Warn,
                    title: nat_title.into(),
                    value: if cgnat {
                        tr(en, "对称 NAT · CGNAT", "Symmetric NAT · CGNAT")
                    } else {
                        tr(en, "对称型 NAT", "Symmetric NAT")
                    }
                    .into(),
                    detail: detail.into(),
                });
            }
            None => {
                let high_latency = pub_summary.max_qad_ms.is_some_and(|ms| ms >= 400);
                let detail = if high_latency {
                    tr(
                        en,
                        "IPv4 UDP 可通，但探测节点延迟较高（≥400 ms），未能判定 NAT 类型",
                        "IPv4 UDP works, but high probe latency (>=400 ms) prevented NAT type detection.",
                    )
                } else {
                    tr(
                        en,
                        "IPv4 UDP 可通，但响应节点数不足，未能判定 NAT 类型",
                        "IPv4 UDP works, but too few probe nodes replied to determine NAT type.",
                    )
                };
                checks.push(CheckItem {
                    id: "nat".into(),
                    level: Level::Info,
                    title: nat_title.into(),
                    value: tr(en, "UDP 可用", "UDP Available").into(),
                    detail: detail.into(),
                });
            }
        }
    }

    // 4a. Self-hosted relays (one row per configured relay group)
    for (idx, p) in own_probes.iter().enumerate() {
        let title = if p.label.is_empty() {
            if en { format!("Private Relay #{}", idx + 1) } else { format!("自建中转 #{}", idx + 1) }
        } else if en {
            format!("Private Relay · {}", p.label)
        } else {
            format!("自建中转 · {}", p.label)
        };
        let best_udp = p.best_qad_ms();
        if let Some(ws_err) = &p.ws_upgrade_err
            && p.https_ms.is_some()
        {
            let rtt = format_rtt(p.https_ms.unwrap_or(0));
            checks.push(CheckItem {
                id: format!("relay-own-{idx}"),
                level: Level::Error,
                title,
                value: tr(en, "WebSocket 异常", "WebSocket Error").into(),
                detail: if en {
                    format!(
                        "HTTPS /ping OK ({rtt}), but {ws_err}. If behind a reverse proxy (Nginx/Caddy), check that WebSocket Upgrade headers for /relay are forwarded."
                    )
                } else {
                    format!(
                        "HTTPS /ping 正常（{rtt}），但 {ws_err}；如使用反代（Nginx/Caddy/宝塔），请检查是否放行 /relay 的 WebSocket Upgrade 头"
                    )
                },
            });
            continue;
        }
        match (p.https_ms, best_udp) {
            (Some(h), Some(u)) if !p.is_lan_relay && u >= 200 && u >= h.saturating_mul(3) => {
                checks.push(CheckItem {
                    id: format!("relay-own-{idx}"),
                    level: Level::Warn,
                    title,
                    value: if en {
                        format!("Slow UDP {}", format_rtt(u))
                    } else {
                        format!("UDP 偏慢 {}", format_rtt(u))
                    },
                    detail: if en {
                        format!(
                            "HTTPS {} · UDP {} — UDP is much slower than TCP (possible ISP UDP QoS or VPN/sidecar detour)",
                            format_rtt(h),
                            format_rtt(u)
                        )
                    } else {
                        format!(
                            "HTTPS {} · UDP {}，UDP 显著慢于 TCP（疑似运营商 UDP QoS 限速或 VPN/旁路由绕路）",
                            format_rtt(h),
                            format_rtt(u)
                        )
                    },
                });
            }
            (Some(h), Some(u)) => {
                let lan_note = if p.is_lan_relay {
                    tr(en, "（局域网）", " (LAN)")
                } else {
                    ""
                };
                checks.push(CheckItem {
                    id: format!("relay-own-{idx}"),
                    level: Level::Ok,
                    title,
                    value: format_rtt(h),
                    detail: if en {
                        format!("HTTPS {} · UDP {}{lan_note} — relay and hole-punching OK", format_rtt(h), format_rtt(u))
                    } else {
                        format!("HTTPS {} · UDP {}{lan_note}，中转与打洞均正常", format_rtt(h), format_rtt(u))
                    },
                });
            }
            (Some(h), None) if p.is_lan_relay => {
                checks.push(CheckItem {
                    id: format!("relay-own-{idx}"),
                    level: Level::Ok,
                    title,
                    value: format_rtt(h),
                    detail: if en {
                        format!("LAN address reachable (HTTPS {})", format_rtt(h))
                    } else {
                        format!("局域网地址可达（HTTPS {}）", format_rtt(h))
                    },
                });
            }
            (Some(h), None) => {
                let detail = if vpn_active {
                    tr(
                        en,
                        "HTTPS 可通，但 UDP 探测（7842/UDP）未响应，可能是当前 VPN 拦截了 UDP；建议将本应用加入分应用白名单",
                        "HTTPS works, but UDP probe (7842/UDP) got no response; VPN may block UDP. Bypass this app in split-tunneling.",
                    )
                } else {
                    tr(
                        en,
                        "HTTPS 可通，但 UDP 探测（7842/UDP）未响应，可能影响经此中转打洞",
                        "HTTPS works, but UDP probe (7842/UDP) timed out; hole-punching via this relay may be affected.",
                    )
                };
                checks.push(CheckItem {
                    id: format!("relay-own-{idx}"),
                    level: Level::Warn,
                    title,
                    value: if en {
                        format!("TCP Only {}", format_rtt(h))
                    } else {
                        format!("仅 TCP {}", format_rtt(h))
                    },
                    detail: detail.into(),
                });
            }
            (None, Some(u)) => {
                let reason = p.https_err.as_deref().unwrap_or(tr(en, "连接超时或无法访问", "Connection timed out or unreachable"));
                checks.push(CheckItem {
                    id: format!("relay-own-{idx}"),
                    level: Level::Error,
                    title,
                    value: tr(en, "HTTPS 不可达", "HTTPS Unreachable").into(),
                    detail: if en {
                        format!("UDP responded ({}), but HTTPS failed: {reason}", format_rtt(u))
                    } else {
                        format!("UDP 有响应（{}），但 HTTPS 失败：{reason}", format_rtt(u))
                    },
                });
            }
            (None, None) => {
                let reason = p.https_err.as_deref().unwrap_or(tr(en, "连接超时或无法访问", "Connection timed out or unreachable"));
                checks.push(CheckItem {
                    id: format!("relay-own-{idx}"),
                    level: Level::Error,
                    title,
                    value: tr(en, "不可达", "Unreachable").into(),
                    detail: reason.into(),
                });
            }
        }
    }

    // 4b. Public assist relays
    let pub_title = tr(en, "公共寻址节点", "Public Assist Relays");
    match (&pub_summary.best_https, &pub_summary.best_qad) {
        (Some((node, h)), qad) => {
            let udp_part = qad
                .as_ref()
                .map(|(qad_node, u)| {
                    if qad_node != node {
                        if en {
                            format!(" · UDP {} ({qad_node})", format_rtt(*u))
                        } else {
                            format!(" · UDP {}（{qad_node}）", format_rtt(*u))
                        }
                    } else {
                        format!(" · UDP {}", format_rtt(*u))
                    }
                })
                .unwrap_or_default();
            if *h >= 500 {
                let detail = if vpn_active {
                    if en {
                        format!("Nearest {node}{udp_part}; high latency with VPN active—try bypassing this app in split-tunneling.")
                    } else {
                        format!("最近节点 {node}{udp_part}；当前开启了 VPN，延迟偏高大概率是代理绕路导致，建议将本应用加入分应用白名单")
                    }
                } else if en {
                    format!("Nearest {node}{udp_part} (addressing only); consider a private relay if slow.")
                } else {
                    format!("最近节点 {node}{udp_part}，仅用于跨网寻址；延迟较高时建议部署自建中转")
                };
                checks.push(CheckItem {
                    id: "relay-pub".into(),
                    level: Level::Warn,
                    title: pub_title.into(),
                    value: if en {
                        format!("{} (slow)", format_rtt(*h))
                    } else {
                        format!("{}（偏慢）", format_rtt(*h))
                    },
                    detail,
                });
            } else {
                checks.push(CheckItem {
                    id: "relay-pub".into(),
                    level: Level::Ok,
                    title: pub_title.into(),
                    value: format_rtt(*h),
                    detail: if en {
                        format!("Nearest {node}{udp_part}")
                    } else {
                        format!("最近节点 {node}{udp_part}")
                    },
                });
            }
        }
        (None, Some((node, u))) => {
            checks.push(CheckItem {
                id: "relay-pub".into(),
                level: Level::Warn,
                title: pub_title.into(),
                value: format!("UDP {}", format_rtt(*u)),
                detail: if en {
                    format!("Node {node} replied over UDP but HTTPS timed out; may be affected by proxy or network jitter.")
                } else {
                    format!("节点 {node} UDP 可通但 HTTPS 未响应，可能受代理或网络波动影响")
                },
            });
        }
        (None, None) => {
            let (level, detail) = if any_own_ok {
                (
                    Level::Warn,
                    tr(
                        en,
                        "无法访问公共寻址节点，但本机可正常访问自建中转，已保存的电脑仍可尝试连接",
                        "Public assist relays unreachable, but your private relay is reachable; saved computers can still connect.",
                    ),
                )
            } else {
                (
                    Level::Error,
                    tr(
                        en,
                        "无法访问公共寻址节点，跨网连接可能不可用，请检查网络或代理设置",
                        "Public assist relays unreachable; remote connections may fail. Check network or proxy settings.",
                    ),
                )
            };
            checks.push(CheckItem {
                id: "relay-pub".into(),
                level,
                title: pub_title.into(),
                value: tr(en, "不可达", "Unreachable").into(),
                detail: detail.into(),
            });
        }
    }

    finalize_report(env, dns_anomaly, net_report, own_probes, pub_summary, checks, elapsed_ms)
}

fn finalize_report(
    env: &AndroidNetInfo,
    dns_anomaly: Option<&DnsAnomaly>,
    net_report: Option<&IrohNetReport>,
    own_probes: &[OwnRelayProbe],
    pub_summary: &PublicRelaySummary,
    checks: Vec<CheckItem>,
    elapsed_ms: u64,
) -> DoctorReport {
    let en = is_en(env);
    let errors = checks.iter().filter(|c| c.level == Level::Error).count();
    let warns = checks.iter().filter(|c| c.level == Level::Warn).count();

    let (level, summary) = if errors > 0 {
        let text = if warns > 0 {
            if en {
                format!("{errors} error(s), {warns} warning(s)")
            } else {
                format!("发现 {errors} 项异常，{warns} 项提示")
            }
        } else if en {
            format!("{errors} network error(s)")
        } else {
            format!("发现 {errors} 项网络异常")
        };
        (Level::Error, text)
    } else if warns > 0 {
        let text = if en {
            format!("Network available ({warns} warning(s))")
        } else {
            format!("网络可用，有 {warns} 项提示")
        };
        (Level::Warn, text)
    } else {
        (
            Level::Ok,
            tr(en, "网络状态良好，适合直连", "Network looks good for direct connection").into(),
        )
    };

    let plain_text = format_plain_text(
        env,
        dns_anomaly,
        net_report,
        own_probes,
        pub_summary,
        &summary,
        elapsed_ms,
        &checks,
    );

    DoctorReport {
        ok: errors == 0,
        level,
        summary,
        elapsed_ms,
        checks,
        plain_text,
    }
}

#[allow(clippy::too_many_arguments)]
fn format_plain_text(
    env: &AndroidNetInfo,
    dns_anomaly: Option<&DnsAnomaly>,
    net_report: Option<&IrohNetReport>,
    own_probes: &[OwnRelayProbe],
    pub_summary: &PublicRelaySummary,
    summary: &str,
    elapsed_ms: u64,
    checks: &[CheckItem],
) -> String {
    let en = is_en(env);
    let mut out = String::new();
    let ver = if env.app_version.is_empty() {
        if cfg!(rc_local_build) { env!("RC_APP_VERSION") } else { env!("CARGO_PKG_VERSION") }
    } else {
        env.app_version.as_str()
    };
    if en {
        out.push_str(&format!("Remote Control Android Network Report (v{ver})\n"));
    } else {
        out.push_str(&format!("Remote Control Android 网络检测报告 (v{ver})\n"));
    }
    if !env.device_model.is_empty() || !env.android_version.is_empty() {
        out.push_str(&format!(
            "{}: {} · Android {}\n",
            tr(en, "设备", "Device"),
            env.device_model.trim(),
            env.android_version.trim()
        ));
    }
    if en {
        out.push_str(&format!("Summary: {summary} ({elapsed_ms} ms)\n"));
    } else {
        out.push_str(&format!("结论: {summary}（耗时 {elapsed_ms} ms）\n"));
    }
    out.push_str("---\n");
    for c in checks {
        out.push_str(&format!(
            "[{}] {}: {}\n    {}\n",
            c.level.tag(en),
            c.title,
            c.value,
            c.detail
        ));
    }
    out.push_str(tr(
        en,
        "\n--- 诊断上下文（含本机网络与中转信息，分享前可按需脱敏） ---\n",
        "\n--- Diagnostic Context (contains device, IP & relay info; redact before sharing if needed) ---\n",
    ));
    out.push_str(&format!(
        "app=Remote Control Android v{ver} (controller; iroh QUIC P2P + optional rc-relay TCP/7843 WebSocket & UDP/7842 QAD)\n"
    ));
    out.push_str(&format!(
        "network=transport:{} has_internet:{} vpn:{} vpn_default_route:{:?} local_v4:[{}] local_v6:[{}]\n",
        if env.transport.is_empty() { "unknown" } else { &env.transport },
        env.has_internet,
        env.has_vpn,
        env.vpn_default_route,
        env.local_v4.join(", "),
        env.local_v6.join(", "),
    ));
    if !env.has_internet || env.transport == "none" {
        out.push_str("dns=skipped\n");
    } else {
        match dns_anomaly {
            Some(DnsAnomaly::FakeIp { host, ip }) => {
                out.push_str(&format!("dns=fake_ip:{host}->{ip}\n"));
            }
            Some(DnsAnomaly::Sinkhole { host, ip }) => {
                out.push_str(&format!("dns=sinkhole:{host}->{ip}\n"));
            }
            None => {
                out.push_str("dns=ok\n");
            }
        }
    }
    if let Some(rep) = net_report {
        out.push_str(&probes::format_nat_and_udp_line(rep));
        out.push('\n');
    }
    for (i, p) in own_probes.iter().enumerate() {
        out.push_str(&p.format_diagnostic_line(i, false));
        out.push('\n');
    }
    out.push_str(&format!(
        "public_relay=best_https:{:?} best_qad:{:?}\n",
        pub_summary.best_https, pub_summary.best_qad
    ));
    out.push_str(tr(
        en,
        "\n提示：本报告含设备与网络地址，发给他人或 AI 排查前可按需遮盖敏感信息。\n",
        "\nTip: This report contains device and IP/relay info. Redact sensitive details before sharing.\n",
    ));
    out
}

fn format_rtt(ms: u64) -> String {
    if ms >= 1000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else {
        format!("{ms} ms")
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use super::*;

    #[test]
    fn mobile_labels_omit_port_query_and_public_suffix() {
        let url: RelayUrl = "https://aps1-1.relay.n0.iroh.link.:7843/?rc-cert=test".parse().unwrap();
        assert_eq!(probes::clean_relay_label(&url, false), "aps1-1.relay.n0.iroh.link");
        assert_eq!(probes::short_public_relay_name(&url), "aps1-1");
    }

    fn sample_env(transport: &str) -> AndroidNetInfo {
        AndroidNetInfo {
            transport: transport.into(),
            has_vpn: false,
            vpn_default_route: None,
            has_internet: transport != "none",
            local_v4: vec!["192.168.1.74".into()],
            local_v6: vec!["240e:3b0:1234::5".into()],
            device_model: "OPPO Find X5".into(),
            android_version: "14".into(),
            app_version: "0.9.5".into(),
            lang: String::new(),
            platform: String::new(),
        }
    }

    #[test]
    fn wifi_dual_stack_cone_nat_all_ok() {
        let env = sample_env("wifi");
        let mut nr = IrohNetReport::default();
        nr.udp_v4 = true;
        nr.udp_v6 = true;
        nr.mapping_varies_by_dest_ipv4 = Some(false);
        nr.mapping_varies_by_dest_ipv6 = Some(false);
        let own = vec![OwnRelayProbe {
            label: "sg.example.com".into(),
            https_ms: Some(68),
            qad_v4_ms: Some(62),
            ..OwnRelayProbe::default()
        }];
        let pub_sum = PublicRelaySummary {
            best_https: Some(("aps1-1".into(), 190)),
            best_qad: Some(("aps1-1".into(), 175)),
            max_qad_ms: Some(175),
        };
        let rep = build_report(&env, None, Some(&nr), &own, &pub_sum, false, 1420);
        assert!(rep.ok);
        assert_eq!(rep.level, Level::Ok);
        assert_eq!(rep.checks.len(), 5);
        assert!(rep.plain_text.contains("OPPO Find X5"));
        assert!(rep.plain_text.contains("sg.example.com"));
        assert!(rep.plain_text.contains("aps1-1"));
    }

    #[test]
    fn cellular_symmetric_nat_warns_nat_only() {
        let env = sample_env("cellular");
        let mut nr = IrohNetReport::default();
        nr.udp_v4 = true;
        nr.udp_v6 = true;
        nr.mapping_varies_by_dest_ipv4 = Some(true);
        let pub_sum = PublicRelaySummary {
            best_https: Some(("aps1-1".into(), 210)),
            best_qad: Some(("aps1-1".into(), 200)),
            max_qad_ms: Some(200),
        };
        let rep = build_report(&env, None, Some(&nr), &[], &pub_sum, false, 1600);
        assert!(rep.ok);
        assert_eq!(rep.level, Level::Warn);
        let nat = rep.checks.iter().find(|c| c.id == "nat").unwrap();
        assert_eq!(nat.level, Level::Warn);
        assert!(nat.value.contains("对称"));
    }

    #[test]
    fn vpn_and_fake_ip_warn_on_network() {
        let mut env = sample_env("wifi");
        env.has_vpn = true;
        let fake = DnsAnomaly::FakeIp {
            host: "aps1-1.relay.n0.iroh.link".to_string(),
            ip: Ipv4Addr::new(198, 18, 0, 12),
        };
        let mut nr = IrohNetReport::default();
        nr.udp_v4 = true;
        nr.mapping_varies_by_dest_ipv4 = Some(false);
        let pub_sum = PublicRelaySummary {
            best_https: Some(("aps1-1".into(), 150)),
            best_qad: Some(("aps1-1".into(), 145)),
            max_qad_ms: Some(145),
        };
        let rep = build_report(&env, Some(&fake), Some(&nr), &[], &pub_sum, false, 1500);
        let net = rep.checks.iter().find(|c| c.id == "network").unwrap();
        assert_eq!(net.level, Level::Warn);
        assert!(net.detail.contains("198.18.0.12"));
    }

    #[test]
    fn captive_portal_reports_error() {
        let env = sample_env("wifi");
        let mut nr = IrohNetReport::default();
        nr.captive_portal = Some(true);
        let rep = build_report(&env, None, Some(&nr), &[], &PublicRelaySummary::default(), false, 2000);
        assert!(!rep.ok);
        assert_eq!(rep.level, Level::Error);
        let nat = rep.checks.iter().find(|c| c.id == "nat").unwrap();
        assert_eq!(nat.level, Level::Error);
        assert!(nat.value.contains("认证"));
    }

    #[test]
    fn ipv4_udp_blocked_with_ipv6_ok_warns_not_errors() {
        let mut env = sample_env("cellular");
        env.has_vpn = true;
        let mut nr = IrohNetReport::default();
        nr.udp_v4 = false;
        nr.udp_v6 = true;
        let pub_sum = PublicRelaySummary {
            best_https: Some(("aps1-1".into(), 1200)),
            best_qad: Some(("aps1-1".into(), 210)),
            max_qad_ms: Some(210),
        };
        let rep = build_report(&env, None, Some(&nr), &[], &pub_sum, false, 1800);
        assert!(rep.ok);
        assert_eq!(rep.level, Level::Warn);
        let nat = rep.checks.iter().find(|c| c.id == "nat").unwrap();
        assert_eq!(nat.level, Level::Warn);
        assert_eq!(nat.value, "IPv4 受阻");
        assert!(nat.detail.contains("VPN"));
        let pub_item = rep.checks.iter().find(|c| c.id == "relay-pub").unwrap();
        assert!(pub_item.value.contains("1.2 s"));
        assert!(pub_item.detail.contains("VPN"));
    }

    #[test]
    fn offline_fast_path_reports_error() {
        let env = sample_env("none");
        let rep = build_report(&env, None, None, &[], &PublicRelaySummary::default(), false, 5);
        assert!(!rep.ok);
        assert_eq!(rep.level, Level::Error);
        assert_eq!(rep.checks.len(), 1);
        assert_eq!(rep.checks[0].value, "未联网");
        assert!(rep.plain_text.contains("dns=skipped"));
    }

    #[test]
    fn switching_network_without_internet_short_circuits() {
        let mut env = sample_env("cellular");
        env.has_internet = false;
        env.local_v4.clear();
        env.local_v6.clear();
        let rep = build_report(&env, None, None, &[], &PublicRelaySummary::default(), false, 5);
        assert!(!rep.ok);
        assert_eq!(rep.level, Level::Error);
        assert_eq!(rep.checks.len(), 1);
        assert!(rep.checks[0].value.contains("正在连接"), "got: {}", rep.checks[0].value);
        assert!(rep.checks.iter().all(|c| c.id != "ipv6"));
    }

    #[test]
    fn probe_own_relay_https_classifies_refused_port_via_source_chain() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let url: RelayUrl =
            format!("https://127.0.0.1:{port}/?rc-cert=11111111111111111111111111111111")
                .parse()
                .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt
            .block_on(probes::probe_https(&[url], rc_relay::tls::ca()))
            .map_err(|e| probes::probe_error_text(e, false))
            .expect_err("closed port must fail");
        assert!(
            err.contains("端口拒绝连接"),
            "closed port should classify via source chain, got: {err}"
        );
    }

    #[test]
    fn virtual_lan_vpn_does_not_false_alarm_and_broken_ws_upgrade_errors() {
        let mut env = sample_env("wifi");
        env.has_vpn = true;
        env.vpn_default_route = Some(false);
        let mut nr = IrohNetReport::default();
        nr.udp_v4 = true;
        nr.mapping_varies_by_dest_ipv4 = Some(false);
        let own = vec![OwnRelayProbe {
            label: "relay.example.com:7843".into(),
            https_ms: Some(22),
            qad_v4_ms: Some(25),
            ws_upgrade_err: Some("/relay 返回 HTTP 502（期望 101 WebSocket 升级）".into()),
            ..OwnRelayProbe::default()
        }];
        let rep = build_report(&env, None, Some(&nr), &own, &PublicRelaySummary::default(), false, 300);
        let net = rep.checks.iter().find(|c| c.id == "network").unwrap();
        assert_eq!(net.level, Level::Ok);
        assert!(net.value.contains("虚拟局域网"));
        let relay = rep.checks.iter().find(|c| c.id == "relay-own-0").unwrap();
        assert_eq!(relay.level, Level::Error);
        assert!(relay.detail.contains("502"));
    }

    #[test]
    fn ios_vpn_and_fake_ip_use_domain_rules_instead_of_android_split_tunnel() {
        let mut env = sample_env("wifi");
        env.platform = "iOS".into();
        env.has_vpn = true;
        let rep = build_report(&env, None, None, &[], &PublicRelaySummary::default(), false, 100);
        let net = rep.checks.iter().find(|c| c.id == "network").unwrap();
        assert_eq!(net.level, Level::Warn);
        assert!(net.detail.contains("DIRECT"));
        assert!(!net.detail.contains("分应用代理"));

        let fake = DnsAnomaly::FakeIp {
            host: "relay.n0.iroh.link".into(),
            ip: Ipv4Addr::new(198, 18, 0, 10),
        };
        let rep_fake =
            build_report(&env, Some(&fake), None, &[], &PublicRelaySummary::default(), false, 100);
        let net_fake = rep_fake.checks.iter().find(|c| c.id == "network").unwrap();
        assert_eq!(net_fake.level, Level::Warn);
        assert!(net_fake.detail.contains("relay.n0.iroh.link"));
        assert!(!net_fake.detail.contains("分应用代理"));
    }

    #[test]
    fn dns_sinkhole_cgnat_and_udp_qos_asymmetry_detected_on_android() {
        let mut env = sample_env("cellular");
        env.local_v4 = vec!["100.64.55.12".into()];
        let mut nr = IrohNetReport::default();
        nr.udp_v4 = true;
        nr.mapping_varies_by_dest_ipv4 = Some(true);
        let own = vec![OwnRelayProbe {
            label: "sg.example.com".into(),
            https_ms: Some(30),
            qad_v4_ms: Some(260),
            ..OwnRelayProbe::default()
        }];
        let sink = DnsAnomaly::Sinkhole {
            host: "sg.example.com".into(),
            ip: IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)),
        };
        let rep = build_report(&env, Some(&sink), Some(&nr), &own, &PublicRelaySummary::default(), false, 400);
        let dns = rep.checks.iter().find(|c| c.id == "dns-sinkhole").expect("sinkhole check");
        assert_eq!(dns.level, Level::Error);
        assert!(dns.detail.contains("0.0.0.0"));

        let nat = rep.checks.iter().find(|c| c.id == "nat").unwrap();
        assert!(nat.value.contains("CGNAT"));

        let relay = rep.checks.iter().find(|c| c.id == "relay-own-0").unwrap();
        assert_eq!(relay.level, Level::Warn);
        assert!(relay.detail.contains("QoS"));
    }
}
