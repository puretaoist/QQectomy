use std::fmt;

use nostr_sdk::error::{Error as SdkError, ErrorKind as SdkErrorKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayFailureKind {
    /// 中继明确拒收（如 blocked/invalid/pow/restricted），消息确定未投递成功
    DefinitiveReject,
    /// 限流/临时错误/断线/超时/取消，消息可能已送达，禁止自动补发邮箱造成重复
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayFailure {
    pub relay: String,
    pub kind: RelayFailureKind,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishError {
    /// 发布前即无已连接中继（明确未投递，允许降级邮箱）
    NoConnectedRelay,
    /// 所有候选均明确拒收（明确未投递，允许自动降级邮箱）
    AllRelaysRejected {
        message: String,
        details: Vec<RelayFailure>,
    },
    /// 存在超时/断线/限流/队列满等不确定结果（消息可能已送达，禁止自动补发邮箱）
    Unconfirmed {
        message: String,
        details: Vec<RelayFailure>,
    },
    /// 发送前编码/内部中断等失败
    Failed { message: String },
}

impl PublishError {
    pub fn can_fallback_to_email(&self) -> bool {
        matches!(self, Self::NoConnectedRelay | Self::AllRelaysRejected { .. })
    }

    pub fn is_unconfirmed(&self) -> bool {
        matches!(self, Self::Unconfirmed { .. })
    }
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoConnectedRelay => f.write_str("Nostr 发布前无可用中继"),
            Self::AllRelaysRejected { message, .. }
            | Self::Unconfirmed { message, .. }
            | Self::Failed { message } => f.write_str(message),
        }
    }
}

pub(super) type Completion = Box<dyn FnOnce(Result<(), PublishError>) + Send>;

pub(super) fn summarize_failures(details: &[RelayFailure]) -> String {
    let mut parts = Vec::new();
    for item in details.iter().take(3) {
        let entry = format!("{}({})", item.relay, item.message);
        if !parts.contains(&entry) {
            parts.push(entry);
        }
    }
    if details.len() > 3 {
        parts.push(format!("等 {} 个中继", details.len()));
    }
    if parts.is_empty() {
        "部分接收者的中继投递未确认".to_owned()
    } else {
        format!("部分接收者的中继投递未确认：{}", parts.join("；"))
    }
}

/// NIP-01 中继在事件已入库时常返回 `OK false duplicate:...`，语义上属于已成功送达。
pub(super) fn is_duplicate_ok_message(reason: &str) -> bool {
    let lower = reason.trim().to_ascii_lowercase();
    lower.starts_with("duplicate:")
        || lower.contains("duplicate:")
        || lower.contains("already have")
}

/// 将单个中继的拒绝文本细粒度分类：仅当确认为确定性拒收才返回 `DefinitiveReject`。
pub(super) fn classify_reject_reason(reason: &str) -> RelayFailureKind {
    let lower = reason.trim().to_ascii_lowercase();
    if lower.is_empty()
        || lower.contains("rate-limit")
        || lower.contains("rate limit")
        || lower.contains("too many")
        || lower.contains("slow down")
        || lower.contains("auth-required")
        || lower.contains("authentication")
        || lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("not connected")
        || lower.contains("disconnect")
        || lower.contains("busy")
        || lower.contains("overloaded")
        || lower.contains("try again")
        || lower.contains("error:")
    {
        RelayFailureKind::Ambiguous
    } else {
        RelayFailureKind::DefinitiveReject
    }
}

/// 分类 `nostr-sdk` 单中继发送错误：返回 `Ok(())` 表示 `duplicate:` 等价成功，否则返回结构化失败原因。
pub(super) fn classify_sdk_send_error(
    relay: &str,
    err: &SdkError,
) -> Result<(), RelayFailure> {
    let msg = err.to_string();
    if is_duplicate_ok_message(&msg) {
        return Ok(());
    }
    let kind = match err.kind() {
        SdkErrorKind::Rejected => classify_reject_reason(&msg),
        _ => RelayFailureKind::Ambiguous,
    };
    Err(RelayFailure {
        relay: relay.to_owned(),
        kind,
        message: clean_relay_reason(&msg),
    })
}

pub(super) fn aggregate_failures(details: Vec<RelayFailure>) -> PublishError {
    let message = summarize_failures(&details);
    let all_definitive = !details.is_empty()
        && details
            .iter()
            .all(|item| item.kind == RelayFailureKind::DefinitiveReject);
    if all_definitive {
        PublishError::AllRelaysRejected { message, details }
    } else {
        PublishError::Unconfirmed { message, details }
    }
}

pub(super) fn clean_relay_reason(raw: &str) -> String {
    let detail: String = raw
        .chars()
        .filter(|ch| !ch.is_control())
        .take(120)
        .collect();
    let trimmed = detail.trim();
    if trimmed.is_empty() {
        "未知错误".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_and_transient_rejects_are_classified_safely() {
        assert!(is_duplicate_ok_message("duplicate: already have this event"));
        assert!(is_duplicate_ok_message("relay message: duplicate: exists"));
        assert!(!is_duplicate_ok_message("blocked: spam"));

        assert_eq!(
            classify_reject_reason("rate-limited: slow down"),
            RelayFailureKind::Ambiguous
        );
        assert_eq!(
            classify_reject_reason("auth-required: sign in first"),
            RelayFailureKind::Ambiguous
        );
        assert_eq!(
            classify_reject_reason("blocked: banned pubkey"),
            RelayFailureKind::DefinitiveReject
        );
        assert_eq!(
            classify_reject_reason("invalid: event too large"),
            RelayFailureKind::DefinitiveReject
        );
    }

    #[test]
    fn mixed_relay_failures_aggregate_and_block_unsafe_email_fallback() {
        let mixed = aggregate_failures(vec![
            RelayFailure {
                relay: "a".into(),
                kind: RelayFailureKind::Ambiguous,
                message: "timeout".into(),
            },
            RelayFailure {
                relay: "b".into(),
                kind: RelayFailureKind::DefinitiveReject,
                message: "blocked".into(),
            },
        ]);
        assert!(mixed.is_unconfirmed());
        assert!(!mixed.can_fallback_to_email());
        assert!(mixed.to_string().contains("a(timeout)"));
        assert!(mixed.to_string().contains("b(blocked)"));

        let rejected = aggregate_failures(vec![
            RelayFailure {
                relay: "a".into(),
                kind: RelayFailureKind::DefinitiveReject,
                message: "blocked".into(),
            },
            RelayFailure {
                relay: "b".into(),
                kind: RelayFailureKind::DefinitiveReject,
                message: "invalid".into(),
            },
        ]);
        assert!(rejected.can_fallback_to_email());
        assert!(!rejected.is_unconfirmed());
    }
}
