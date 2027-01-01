use crate::models::{
    ContentKind, ConversationKind, DeliveryPolicy, RoutePreference, TransportKind,
};
use crate::p2p::SMALL_MEDIA_NOSTR_LIMIT_BYTES;

/// 私聊邮箱只是备用地址，群聊中的邮箱则可能是独立成员，不能静默丢弃。
pub(super) fn apply_recipient_policy(
    policy: DeliveryPolicy,
    preference: RoutePreference,
    kind: ConversationKind,
    peers: &mut Vec<String>,
    emails: &mut Vec<String>,
) -> Result<(), String> {
    if !policy.allows_email() {
        if preference == RoutePreference::ForceEmail {
            return Err("此消息不允许通过邮箱发送".into());
        }
        if kind == ConversationKind::Group
            && preference == RoutePreference::Auto
            && !emails.is_empty()
        {
            return Err("此消息禁止邮件投递，无法覆盖群内邮箱成员".into());
        }
        emails.clear();
    }
    if kind == ConversationKind::Group {
        match preference {
            RoutePreference::ForceNostr => emails.clear(),
            RoutePreference::ForceEmail => peers.clear(),
            RoutePreference::Auto => {}
        }
    }
    Ok(())
}

/// 内容类型感知的路由计划（供单测与执行器共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePlan {
    pub primary: TransportKind,
    pub fallback: Option<TransportKind>,
    pub fallback_reason_hint: Option<&'static str>,
    pub inline_nostr_media: bool,
    pub send_nostr_manifest_on_email: bool,
}

/// 根据附件体积判定内容分类。
pub fn classify_content_kind(attachment_size: Option<u64>) -> ContentKind {
    match attachment_size {
        None => ContentKind::Text,
        Some(sz) if sz <= SMALL_MEDIA_NOSTR_LIMIT_BYTES => ContentKind::SmallMedia,
        Some(_) => ContentKind::LargeFile,
    }
}

/// 内容类型感知路由纯函数：覆盖 P2P / Nostr / Email 全部降级链路与手动强制优先级。
#[allow(clippy::too_many_arguments)]
pub fn plan_route(
    pref: RoutePreference,
    content_kind: ContentKind,
    has_peer_pubkey: bool,
    has_peer_email: bool,
    p2p_active_session: bool,
    p2p_available: bool,
    nostr_online: bool,
    email_enabled: bool,
) -> Result<RoutePlan, String> {
    use ContentKind::{LargeFile, SmallMedia, Text};
    use TransportKind::{Email, Nostr, P2p};

    let mail = (has_peer_email && email_enabled).then_some(Email);
    let relay = has_peer_pubkey && nostr_online;
    let direct = has_peer_pubkey && p2p_available;
    let (primary, fallback, fallback_reason_hint) = match pref {
        RoutePreference::ForceNostr => {
            if !has_peer_pubkey {
                return Err("该会话未绑定对方 Nostr 公钥（npub）".to_string());
            }
            if content_kind == LargeFile {
                return Err(
                    "大附件不允许经 Nostr 传输，请切换自动（P2P -> 邮箱）或强制邮箱通道"
                        .to_string(),
                );
            }
            (Nostr, None, None)
        }
        RoutePreference::ForceEmail => {
            if !email_enabled {
                return Err("尚未配置邮箱兜底通道（可在设置中一键配置 QQ 邮箱授权码）".to_string());
            }
            if !has_peer_email {
                return Err("该会话未绑定对方邮箱地址".to_string());
            }
            (Email, None, Some("用户手动强制邮箱通道"))
        }
        RoutePreference::Auto => match content_kind {
            // 文字只复用已有直连。无邮箱时保留离线 Nostr 投递路径。
            Text if has_peer_pubkey && p2p_active_session => {
                let next = if relay { Nostr } else { mail.unwrap_or(Nostr) };
                (P2p, Some(next), None)
            }
            Text if relay || (has_peer_pubkey && mail.is_none()) => (Nostr, mail, None),
            Text if mail.is_some() => {
                let reason = if has_peer_pubkey {
                    "Nostr 中继离线，已自动降级邮箱"
                } else {
                    "纯邮箱联系人，直走邮箱通道"
                };
                (Email, None, Some(reason))
            }
            Text => return Err("未找到可用发送通道：请绑定对方 npub 或配置邮箱兜底".to_string()),
            SmallMedia if direct => (P2p, relay.then_some(Nostr).or(mail), None),
            SmallMedia if relay => (
                Nostr,
                mail,
                Some("P2P 未启用或不可用，小内容已降级 Nostr 加密内嵌"),
            ),
            SmallMedia if mail.is_some() => {
                (Email, None, Some("P2P 与 Nostr 均不可用，小内容已降级邮箱"))
            }
            SmallMedia => {
                return Err("发送小附件需要启用 P2P、连上 Nostr 中继或配置邮箱兜底".to_string())
            }
            LargeFile if direct => (P2p, mail, None),
            LargeFile if mail.is_some() => (
                Email,
                None,
                Some("P2P 未启用或被代理策略禁止，大附件走邮箱兜底"),
            ),
            LargeFile => {
                return Err(
                    "发送大附件需开启 P2P 直连（与在线 Nostr 联系人）或配置邮箱兜底通道"
                        .to_string(),
                )
            }
        },
    };
    Ok(RoutePlan {
        primary,
        fallback,
        fallback_reason_hint,
        inline_nostr_media: content_kind == SmallMedia && primary != Email,
        send_nostr_manifest_on_email: pref == RoutePreference::Auto
            && content_kind == LargeFile
            && relay,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipient_policy_preserves_direct_fallbacks_and_group_coverage() {
        use ConversationKind::{Direct, Group};
        use DeliveryPolicy::{NoEmail, Standard};
        use RoutePreference::{Auto, ForceEmail, ForceNostr};
        let recipients = |policy, pref, kind| {
            let mut peers = vec!["peer".to_owned()];
            let mut emails = vec!["mail@example.invalid".to_owned()];
            apply_recipient_policy(policy, pref, kind, &mut peers, &mut emails)
                .map(|_| (peers.len(), emails.len()))
        };
        assert_eq!(recipients(Standard, Auto, Direct).unwrap(), (1, 1));
        assert_eq!(recipients(Standard, Auto, Group).unwrap(), (1, 1));
        assert_eq!(recipients(Standard, ForceEmail, Group).unwrap(), (0, 1));
        assert_eq!(recipients(NoEmail, Auto, Direct).unwrap(), (1, 0));
        assert_eq!(recipients(NoEmail, ForceNostr, Group).unwrap(), (1, 0));
        assert!(recipients(NoEmail, Auto, Group).is_err());
        assert!(recipients(NoEmail, ForceEmail, Direct).is_err());
        assert!(recipients(NoEmail, ForceEmail, Group).is_err());
    }

    #[test]
    fn offline_text_and_media_keep_distinct_fallbacks() {
        use ContentKind::{LargeFile, SmallMedia, Text};
        use RoutePreference::{Auto, ForceEmail};
        use TransportKind::{Email, Nostr, P2p};

        let offline = |kind, active, mail| {
            plan_route(Auto, kind, true, true, active, true, false, mail).unwrap()
        };
        assert_eq!(offline(Text, false, false).primary, Nostr);
        assert_eq!(offline(Text, true, false).fallback, Some(Nostr));
        assert_eq!(offline(Text, true, true).fallback, Some(Email));
        let small = offline(SmallMedia, false, false);
        assert_eq!((small.primary, small.fallback), (P2p, None));
        assert!(small.inline_nostr_media);
        assert_eq!(offline(SmallMedia, false, true).fallback, Some(Email));

        let mail =
            |pref, kind| plan_route(pref, kind, true, true, false, false, true, true).unwrap();
        assert!(mail(Auto, LargeFile).send_nostr_manifest_on_email);
        assert!(!mail(ForceEmail, LargeFile).send_nostr_manifest_on_email);
        assert!(!mail(ForceEmail, SmallMedia).inline_nostr_media);
    }
}

/// 兼容旧调用的路由包装函数。
pub fn decide_transport(
    pref: RoutePreference,
    has_peer_pubkey: bool,
    has_peer_email: bool,
    nostr_online: bool,
    email_enabled: bool,
    has_attachment: bool,
) -> Result<TransportKind, String> {
    let ck = if has_attachment {
        ContentKind::LargeFile
    } else {
        ContentKind::Text
    };
    plan_route(
        pref,
        ck,
        has_peer_pubkey,
        has_peer_email,
        false,
        false,
        nostr_online,
        email_enabled,
    )
    .map(|p| p.primary)
}
