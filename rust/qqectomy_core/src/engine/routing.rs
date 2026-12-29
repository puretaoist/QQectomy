use crate::models::{ContentKind, RoutePreference, TransportKind};
use crate::p2p::SMALL_MEDIA_NOSTR_LIMIT_BYTES;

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
    let email_ready = has_peer_email && email_enabled;
    match pref {
        RoutePreference::ForceNostr => {
            if !has_peer_pubkey {
                return Err("该会话未绑定对方 Nostr 公钥（npub）".to_string());
            }
            if content_kind == ContentKind::LargeFile {
                return Err(
                    "大附件不允许经 Nostr 传输，请切换自动（P2P -> 邮箱）或强制邮箱通道"
                        .to_string(),
                );
            }
            Ok(RoutePlan {
                primary: TransportKind::Nostr,
                fallback: None,
                fallback_reason_hint: None,
                inline_nostr_media: content_kind == ContentKind::SmallMedia,
                send_nostr_manifest_on_email: false,
            })
        }
        RoutePreference::ForceEmail => {
            if !email_enabled {
                return Err("尚未配置邮箱兜底通道（可在设置中一键配置 QQ 邮箱授权码）".to_string());
            }
            if !has_peer_email {
                return Err("该会话未绑定对方邮箱地址".to_string());
            }
            Ok(RoutePlan {
                primary: TransportKind::Email,
                fallback: None,
                fallback_reason_hint: Some("用户手动强制邮箱通道"),
                inline_nostr_media: false,
                send_nostr_manifest_on_email: false,
            })
        }
        RoutePreference::Auto => match content_kind {
            ContentKind::Text => {
                // 普通文字：已有可复用 P2P 直连时走 P2P；否则立即走 Nostr，绝不等待 P2P 握手超时
                if has_peer_pubkey && p2p_active_session {
                    let fb = if nostr_online {
                        Some(TransportKind::Nostr)
                    } else if email_ready {
                        Some(TransportKind::Email)
                    } else {
                        Some(TransportKind::Nostr)
                    };
                    return Ok(RoutePlan {
                        primary: TransportKind::P2p,
                        fallback: fb,
                        fallback_reason_hint: None,
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: false,
                    });
                }
                if has_peer_pubkey && nostr_online {
                    return Ok(RoutePlan {
                        primary: TransportKind::Nostr,
                        fallback: if email_ready {
                            Some(TransportKind::Email)
                        } else {
                            None
                        },
                        fallback_reason_hint: None,
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: false,
                    });
                }
                if email_ready {
                    return Ok(RoutePlan {
                        primary: TransportKind::Email,
                        fallback: None,
                        fallback_reason_hint: Some(if has_peer_pubkey {
                            "Nostr 中继离线，已自动降级邮箱"
                        } else {
                            "纯邮箱联系人，直走邮箱通道"
                        }),
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: false,
                    });
                }
                if has_peer_pubkey {
                    return Ok(RoutePlan {
                        primary: TransportKind::Nostr,
                        fallback: None,
                        fallback_reason_hint: None,
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: false,
                    });
                }
                Err("未找到可用发送通道：请绑定对方 npub 或配置邮箱兜底".to_string())
            }
            ContentKind::SmallMedia => {
                // 小内容（<= 28KB）：P2P -> Nostr 加密内嵌 -> Email
                if has_peer_pubkey && p2p_available {
                    let fb = if nostr_online {
                        Some(TransportKind::Nostr)
                    } else if email_ready {
                        Some(TransportKind::Email)
                    } else {
                        None
                    };
                    return Ok(RoutePlan {
                        primary: TransportKind::P2p,
                        fallback: fb,
                        fallback_reason_hint: None,
                        inline_nostr_media: true,
                        send_nostr_manifest_on_email: false,
                    });
                }
                if has_peer_pubkey && nostr_online {
                    return Ok(RoutePlan {
                        primary: TransportKind::Nostr,
                        fallback: if email_ready {
                            Some(TransportKind::Email)
                        } else {
                            None
                        },
                        fallback_reason_hint: Some(
                            "P2P 未启用或不可用，小内容已降级 Nostr 加密内嵌",
                        ),
                        inline_nostr_media: true,
                        send_nostr_manifest_on_email: false,
                    });
                }
                if email_ready {
                    return Ok(RoutePlan {
                        primary: TransportKind::Email,
                        fallback: None,
                        fallback_reason_hint: Some("P2P 与 Nostr 均不可用，小内容已降级邮箱"),
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: false,
                    });
                }
                Err("发送小附件需要启用 P2P、连上 Nostr 中继或配置邮箱兜底".to_string())
            }
            ContentKind::LargeFile => {
                // 大附件（> 28KB）：P2P -> Email，绝不经 Nostr 传文件本体
                if has_peer_pubkey && p2p_available {
                    return Ok(RoutePlan {
                        primary: TransportKind::P2p,
                        fallback: if email_ready {
                            Some(TransportKind::Email)
                        } else {
                            None
                        },
                        fallback_reason_hint: None,
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: nostr_online,
                    });
                }
                if email_ready {
                    return Ok(RoutePlan {
                        primary: TransportKind::Email,
                        fallback: None,
                        fallback_reason_hint: Some("P2P 未启用或被代理策略禁止，大附件走邮箱兜底"),
                        inline_nostr_media: false,
                        send_nostr_manifest_on_email: has_peer_pubkey && nostr_online,
                    });
                }
                Err(
                    "发送大附件需开启 P2P 直连（与在线 Nostr 联系人）或配置邮箱兜底通道"
                        .to_string(),
                )
            }
        },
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
