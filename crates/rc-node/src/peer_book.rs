use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::anyhow;
use iroh_base::RelayUrl;
use rc_net::net::{FastRtt, PathId, PathKind};
use rc_proto::i18n::{is_english, tr_for};
use rc_proto::proto::{
    EVENT_ASK, EVENT_FORGET, EVENT_NO, EVENT_NONE, EVENT_REMEMBER,
    REFUSE_BATCH_EXPIRED, REFUSE_BATCH_FULL, REFUSE_BATCH_INVALID, REFUSE_CODE_EXPIRED,
    REFUSE_CODE_UNKNOWN, REFUSE_CODE_USED, REFUSE_FORGOTTEN,
};

pub const REDIAL_FIRST: Duration = Duration::from_secs(4);
pub const REDIAL_CAP: Duration = Duration::from_secs(120);

pub const KEEP_OPEN: Duration = Duration::from_secs(10);
pub const KEEP_WAIT: Duration = Duration::from_secs(15);
pub const KEEP_WAIT_MAX: Duration = Duration::from_secs(300);

/// Smooth samples only while the same path stays selected on this meet
/// connection. Zero in the snapshot means "no RTT measurement".
#[derive(Default)]
pub struct MeetRtt {
    route: Option<(PathId, PathKind)>,
    filter: FastRtt,
}

impl MeetRtt {
    pub fn reset(&mut self) {
        self.route = None;
        self.filter.reset();
    }

    pub fn sample(&mut self, sample: Option<(PathId, PathKind, f64)>) -> (PathKind, f64) {
        let Some((id, kind, ms)) = sample else {
            self.reset();
            return (PathKind::None, 0.0);
        };
        if !ms.is_finite() || ms <= 0.0 {
            self.reset();
            return (kind, 0.0);
        }
        if self.route != Some((id, kind)) {
            self.filter.reset();
            self.route = Some((id, kind));
        }
        (kind, self.filter.push(ms))
    }
}

/// A keeper is wanted when the meet connection has been open for `KEEP_OPEN`
/// and still has no path through the computer's relay.
pub fn keep_wanted(main_through: bool, main_age: Option<Duration>) -> bool {
    !main_through && main_age.is_some_and(|a| a >= KEEP_OPEN)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeeperState {
    /// It has its path through the relay.
    Holds,
    /// Not yet, but still within `KEEP_OPEN`.
    Opening,
    /// Closed, no path within `KEEP_OPEN`, or lost it: closed and tried again.
    Failed,
}

pub fn keeper_state(open: bool, through: bool, age: Duration) -> KeeperState {
    if !open {
        KeeperState::Failed
    } else if through {
        KeeperState::Holds
    } else if age < KEEP_OPEN {
        KeeperState::Opening
    } else {
        KeeperState::Failed
    }
}

/// A request to remember each other (`devices-and-relay.md` 3.3), until
/// the other side answers or one of the two windows closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    None,
    /// This computer asked; waiting for the other side.
    Out,
    /// The other side asked; waiting for this computer's user.
    In,
}

impl Ask {
    pub fn as_str(self) -> &'static str {
        match self {
            Ask::None => "none",
            Ask::In => "in",
            Ask::Out => "out",
        }
    }

    pub fn wish(self, forgotten: bool, listed: bool, tell: bool, refusing: bool) -> u8 {
        if forgotten {
            EVENT_FORGET
        } else if tell {
            EVENT_REMEMBER
        } else if listed {
            EVENT_NONE
        } else if refusing {
            EVENT_NO
        } else if self == Ask::Out {
            EVENT_ASK
        } else {
            EVENT_NONE
        }
    }

    /// An unsolicited REMEMBER is a request, not authorization.
    pub fn heard(self, event: u8, listed: bool, refusing: bool) -> Remember {
        match event {
            EVENT_ASK if listed => Remember::Tell,
            EVENT_ASK | EVENT_REMEMBER if !listed && !refusing => match self {
                Ask::Out => Remember::Accept,
                Ask::None => Remember::Prompt,
                Ask::In => Remember::Ignore,
            },
            EVENT_NO => Remember::Declined,
            EVENT_FORGET => Remember::Forget,
            _ => Remember::Ignore,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remember {
    Tell,
    Accept,
    Prompt,
    Declined,
    Forget,
    Ignore,
}

/// Move off a dead address immediately; otherwise require two successive wins.
/// A failed probe or the current address winning breaks the streak.
pub fn relay_switch(
    pending: &mut BTreeMap<String, RelayUrl>,
    key: &str,
    alternative: Option<(RelayUrl, RelayUrl, bool)>,
) -> Option<(RelayUrl, RelayUrl)> {
    let previous = pending.remove(key);
    let (current, winner, current_dead) = alternative?;
    if current_dead || previous.as_ref() == Some(&winner) {
        Some((current, winner))
    } else {
        pending.insert(key.to_owned(), winner);
        None
    }
}

#[derive(Debug)]
pub enum PairingMeetError {
    RelayUnreachable,
    UnknownInvite,
    Other(anyhow::Error),
}

pub fn pairing_feedback(
    meet: Result<(), PairingMeetError>,
    has_direct: bool,
) -> anyhow::Result<&'static str> {
    pairing_feedback_for(meet, has_direct, is_english())
}

fn pairing_feedback_for(
    meet: Result<(), PairingMeetError>,
    has_direct: bool,
    en: bool,
) -> anyhow::Result<&'static str> {
    match meet {
        Ok(()) => Ok(tr_for(en, "连接码已识别，正在与对方握手…", "Connection code recognized. Connecting…")),
        Err(PairingMeetError::RelayUnreachable) if has_direct => Ok(tr_for(
            en,
            "连接码已识别。中转未响应，正在尝试直连电脑…",
            "Connection code recognized. The relay didn't respond. Trying a direct connection…",
        )),
        Err(PairingMeetError::RelayUnreachable) => Err(anyhow!(tr_for(
            en,
            "连接码已识别，但中转未响应，也没有可用的直连地址。请让两台设备连同一 Wi-Fi，或检查中转网络后重试。",
            "The relay didn't respond and no direct address is available. Connect both devices to the same Wi-Fi or check the relay network and retry.",
        ))),
        Err(PairingMeetError::UnknownInvite) => Err(anyhow!(tr_for(
            en,
            "中转未接受该连接码（可能已用过、过期，或设备已从该中转移除）。请确认电脑仍在该中转中后重新生成连接码。",
            "The relay rejected the code. It may have expired or been used, or the computer may have been removed. Check that the computer is still on this relay and generate a new code.",
        ))),
        Err(PairingMeetError::Other(e)) => Err(anyhow!(
            "{}{e:#}",
            tr_for(en, "连接码已识别，但中转握手失败：", "Connection code recognized, but the relay handshake failed: "),
        )),
    }
}

pub fn refusal_text(reason: u8) -> &'static str {
    refusal_text_for(reason, is_english())
}

fn refusal_text_for(reason: u8, en: bool) -> &'static str {
    match reason {
        REFUSE_FORGOTTEN => tr_for(en, "对方已把这台设备从设备列表中删除", "The other device removed this device from its list."),
        REFUSE_CODE_EXPIRED => tr_for(
            en, "连接码已过期（超过 1 小时），请在对方重新复制",
            "The connection code expired after one hour. Copy a new one on the other device.",
        ),
        REFUSE_CODE_USED => tr_for(
            en, "连接码已被其他设备使用，请在对方重新复制",
            "Another device used this connection code. Copy a new one on the other device.",
        ),
        REFUSE_CODE_UNKNOWN => tr_for(
            en, "连接码无效或对方软件已重启，请重新复制",
            "The code is invalid or the remote app restarted. Copy a new code.",
        ),
        REFUSE_BATCH_EXPIRED => tr_for(
            en, "批量注册码已过期，请在控制端重新生成",
            "The batch registration code expired. Generate a new one on the controller.",
        ),
        REFUSE_BATCH_FULL => tr_for(
            en, "批量注册码已达到设备上限，请在控制端重新生成",
            "The batch registration code reached its device limit. Generate a new one on the controller.",
        ),
        REFUSE_BATCH_INVALID => tr_for(
            en, "批量注册码无效或已被撤销，请在控制端重新生成",
            "The batch registration code is invalid or revoked. Generate a new one on the controller.",
        ),
        _ => tr_for(en, "对方尚未认识这台设备", "The other device doesn't recognize this device yet."),
    }
}

/// Wait before the next redial after `fails` consecutive failed attempts:
/// 4, 8, 16, 32, 64, then capped at 120 s.
pub fn redial_wait(fails: u32) -> Duration {
    let n = fails.saturating_sub(1).min(16);
    REDIAL_FIRST.saturating_mul(1 << n).min(REDIAL_CAP)
}

/// Exponential backoff for failed keeper connections: doubles from 15 s up to 300 s.
pub fn keep_wait(current: Duration) -> Duration {
    current.saturating_mul(2).min(KEEP_WAIT_MAX)
}

/// The own relay group that `url` is an address of.
pub fn group_of<'a>(relays: &'a [Vec<RelayUrl>], url: &RelayUrl) -> Option<&'a Vec<RelayUrl>> {
    relays.iter().find(|g| g.contains(url))
}

/// Returns `group` with `first` moved to the front.
pub fn first_of(group: &[RelayUrl], first: &RelayUrl) -> Vec<RelayUrl> {
    let mut v = vec![first.clone()];
    v.extend(group.iter().filter(|u| *u != first).cloned());
    v
}

/// The address currently used for relay group `group`: the last reachable
/// override from `active` if still in `group`, otherwise `group[0]`.
pub fn active_url(group: &[RelayUrl], active: &BTreeMap<String, RelayUrl>) -> Option<RelayUrl> {
    let key = group.first()?.to_string();
    if let Some(u) = active.get(&key)
        && group.contains(u)
    {
        return Some(u.clone());
    }
    group.first().cloned()
}

/// The primary relay group, if `primary` is enabled: the first group in `relays`.
pub fn primary_of(relays: &[Vec<RelayUrl>], primary: bool) -> Option<&Vec<RelayUrl>> {
    relays.first().filter(|_| primary)
}

/// Active reachable URL for each configured own relay group, or `None` if empty.
pub fn own_map(
    relays: &[Vec<RelayUrl>],
    active: &BTreeMap<String, RelayUrl>,
) -> Option<Vec<RelayUrl>> {
    let v: Vec<RelayUrl> = relays
        .iter()
        .filter_map(|g| active_url(g, active))
        .collect();
    (!v.is_empty()).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> RelayUrl {
        s.parse().expect("valid relay url")
    }

    #[test]
    fn relay_switch_requires_consecutive_wins_unless_dead() {
        let a = url("https://a.example.com/");
        let b = url("https://b.example.com/");
        let c = url("https://c.example.com/");
        let mut pending = BTreeMap::new();
        let mut vote = |winner: &RelayUrl, dead| {
            relay_switch(&mut pending, "a", (winner != &a).then(|| (a.clone(), winner.clone(), dead)))
        };
        assert_eq!(vote(&b, false), None);
        assert_eq!(vote(&a, false), None);
        assert_eq!(vote(&b, false), None);
        assert_eq!(vote(&c, false), None);
        assert_eq!(vote(&c, false), Some((a.clone(), c)));
        assert_eq!(vote(&b, true), Some((a.clone(), b.clone())));
    }

    #[test]
    fn remembering_requires_consent_and_forgetting_takes_precedence() {
        assert_eq!(Ask::Out.wish(true, true, true, false), EVENT_FORGET);
        assert_eq!(Ask::None.heard(EVENT_REMEMBER, false, false), Remember::Prompt);
        assert_eq!(Ask::Out.heard(EVENT_ASK, false, false), Remember::Accept);
        assert_eq!(Ask::Out.heard(EVENT_ASK, false, true), Remember::Ignore);
        assert_eq!(Ask::None.heard(EVENT_ASK, true, false), Remember::Tell);
    }

    #[test]
    fn redial_and_keep_wait_backoff() {
        assert_eq!(redial_wait(0), Duration::from_secs(4));
        assert_eq!(redial_wait(1), Duration::from_secs(4));
        assert_eq!(redial_wait(2), Duration::from_secs(8));
        assert_eq!(redial_wait(3), Duration::from_secs(16));
        assert_eq!(redial_wait(4), Duration::from_secs(32));
        assert_eq!(redial_wait(5), Duration::from_secs(64));
        assert_eq!(redial_wait(6), Duration::from_secs(120));
        assert_eq!(redial_wait(20), Duration::from_secs(120));

        let mut w = KEEP_WAIT;
        let mut seen = vec![w.as_secs()];
        for _ in 0..6 {
            w = keep_wait(w);
            seen.push(w.as_secs());
        }
        assert_eq!(seen, [15, 30, 60, 120, 240, 300, 300]);
    }

    #[test]
    fn pairing_and_refusal_follow_the_selected_language() {
        use PairingMeetError::*;
        for (en, recognized, direct, rejected, expired) in [
            (false, "连接码已识别", "尝试直连", "未接受", "过期"),
            (true, "Connection code recognized", "direct connection", "rejected", "expired"),
        ] {
            assert!(pairing_feedback_for(Ok(()), false, en).unwrap().contains(recognized));
            assert!(pairing_feedback_for(Err(RelayUnreachable), true, en).unwrap().contains(direct));
            let offline = pairing_feedback_for(Err(RelayUnreachable), false, en).unwrap_err();
            assert!(offline.to_string().contains(if en { "no direct address" } else { "没有可用的直连地址" }));
            let invalid = pairing_feedback_for(Err(UnknownInvite), true, en).unwrap_err();
            assert!(invalid.to_string().contains(rejected));
            let other = pairing_feedback_for(Err(Other(anyhow!("detail"))), true, en).unwrap_err();
            assert!(other.to_string().starts_with(recognized));
            assert!(other.to_string().ends_with("detail"));
            assert!(refusal_text_for(REFUSE_CODE_EXPIRED, en).contains(expired));
            assert!(refusal_text_for(REFUSE_BATCH_EXPIRED, en).contains(expired));
            assert!(refusal_text_for(255, en).contains(if en { "recognize" } else { "认识" }));
        }
    }

    #[test]
    fn pairing_feedback_and_refusal_text() {
        assert!(pairing_feedback(Ok(()), false).is_ok());
        assert!(
            pairing_feedback(Err(PairingMeetError::RelayUnreachable), true)
                .unwrap()
                .contains("尝试直连")
        );
        assert!(pairing_feedback(Err(PairingMeetError::RelayUnreachable), false).is_err());
        assert!(pairing_feedback(Err(PairingMeetError::UnknownInvite), true).is_err());
        assert!(pairing_feedback(Err(PairingMeetError::Other(anyhow!("boom"))), true).is_err());

        assert!(refusal_text(REFUSE_FORGOTTEN).contains("删除"));
        assert!(refusal_text(REFUSE_CODE_EXPIRED).contains("过期"));
        assert!(refusal_text(REFUSE_CODE_USED).contains("使用"));
        assert!(refusal_text(REFUSE_CODE_UNKNOWN).contains("无效"));
        assert!(refusal_text(REFUSE_BATCH_EXPIRED).contains("批量注册码"));
        assert!(refusal_text(REFUSE_BATCH_FULL).contains("上限"));
        assert!(refusal_text(REFUSE_BATCH_INVALID).contains("无效"));
        assert!(refusal_text(255).contains("认识"));
    }

    #[test]
    fn relay_group_helpers() {
        let a1 = url("https://relay-a1.example.com/");
        let a2 = url("https://relay-a2.example.com/");
        let b1 = url("https://relay-b1.example.com/");
        let relays = vec![vec![a1.clone(), a2.clone()], vec![b1.clone()]];

        assert_eq!(group_of(&relays, &a2), Some(&relays[0]));
        assert_eq!(group_of(&relays, &url("https://other.example.com/")), None);
        assert_eq!(first_of(&relays[0], &a2), vec![a2.clone(), a1.clone()]);

        let mut active = BTreeMap::new();
        assert_eq!(active_url(&relays[0], &active), Some(a1.clone()));
        active.insert(a1.to_string(), a2.clone());
        assert_eq!(active_url(&relays[0], &active), Some(a2.clone()));

        assert_eq!(primary_of(&relays, false), None);
        assert_eq!(primary_of(&relays, true), Some(&relays[0]));

        assert_eq!(own_map(&relays, &active), Some(vec![a2, b1]));
    }
}
