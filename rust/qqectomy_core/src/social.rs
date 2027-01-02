//! 联系人与群控协议（无服务器签名控制消息）：
//! - 好友邀请/接受、带版本号与 BIP-340 签名的公开资料更新
//! - 不可预测随机群 ID、带版本号与群主签名的群邀请/群更新/解散控制消息
//! - 统一成员语义（`members` 始终包含群主/自己）与群规模上限校验（`GROUP_MAX_MEMBERS = 10`）

use crate::crypto::{parse_pubkey, verify_schnorr, EchoKeyPair};
use crate::email::{parse_mailbox, sanitize_email_address};
use crate::models::{GroupPermissions, GROUP_MAX_MEMBERS};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub const SOCIAL_CTRL_PREFIX: &str = "\x1eQQECTOMY_SOCIAL_V1:";
pub const AVATAR_MIME_PNG: &str = "image/png";
pub const AVATAR_MAX_BYTES: usize = 28 * 1024;
pub const AVATAR_MAX_DIMENSION: u32 = 512;
pub const STICKER_MAX_BYTES: usize = 512 * 1024;
pub const STICKER_MAX_DIMENSION: u32 = 512;

fn png_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn valid_png_color_depth(bit_depth: u8, color_type: u8) -> bool {
    match color_type {
        0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        2 | 4 | 6 => matches!(bit_depth, 8 | 16),
        3 => matches!(bit_depth, 1 | 2 | 4 | 8),
        _ => false,
    }
}

/// 校验受限 PNG 位图（拒绝伪装扩展名、超限尺寸、损坏 CRC 和截断文件）。
pub fn validate_png_with_bounds(
    bytes: &[u8],
    max_bytes: usize,
    max_dimension: u32,
    require_square: bool,
    label: &str,
) -> Result<(u32, u32), String> {
    if bytes.len() < 33 || bytes.len() > max_bytes {
        return Err(format!(
            "{label}大小必须在 33B 到 {}KB 之间",
            max_bytes / 1024
        ));
    }
    if &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err(format!("{label}必须是 PNG 位图"));
    }

    let mut offset = 8usize;
    let mut dimensions = None;
    let mut saw_idat = false;
    let mut saw_iend = false;
    while offset < bytes.len() {
        if bytes.len() - offset < 12 {
            return Err(format!("{label} PNG 分块不完整"));
        }
        let data_len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let data_start = offset
            .checked_add(8)
            .ok_or_else(|| format!("{label} PNG 分块长度溢出"))?;
        let crc_start = data_start
            .checked_add(data_len)
            .ok_or_else(|| format!("{label} PNG 分块长度溢出"))?;
        let chunk_end = crc_start
            .checked_add(4)
            .ok_or_else(|| format!("{label} PNG 分块长度溢出"))?;
        if chunk_end > bytes.len() {
            return Err(format!("{label} PNG 分块越界"));
        }

        let chunk_type = &bytes[offset + 4..data_start];
        if !chunk_type.iter().all(|byte| byte.is_ascii_alphabetic()) {
            return Err(format!("{label} PNG 分块类型无效"));
        }
        let stored_crc = u32::from_be_bytes([
            bytes[crc_start],
            bytes[crc_start + 1],
            bytes[crc_start + 2],
            bytes[crc_start + 3],
        ]);
        if png_crc32(&bytes[offset + 4..crc_start]) != stored_crc {
            return Err(format!("{label} PNG 分块校验失败"));
        }

        if dimensions.is_none() {
            if chunk_type != b"IHDR" || data_len != 13 {
                return Err(format!("{label} PNG 缺少有效 IHDR"));
            }
            let data = &bytes[data_start..crc_start];
            let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
            let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
            if width == 0
                || height == 0
                || width > max_dimension
                || height > max_dimension
                || (require_square && width != height)
            {
                return Err(if require_square {
                    format!("{label}必须是方形且边长不超过 {max_dimension}px")
                } else {
                    format!("{label}边长不能超过 {max_dimension}px")
                });
            }
            if !valid_png_color_depth(data[8], data[9])
                || data[10] != 0
                || data[11] != 0
                || data[12] > 1
            {
                return Err(format!("{label} PNG 的 IHDR 参数无效"));
            }
            dimensions = Some((width, height));
        } else if chunk_type == b"IHDR" {
            return Err(format!("{label} PNG 包含重复 IHDR"));
        }

        if chunk_type == b"IDAT" {
            saw_idat = true;
        } else if chunk_type == b"IEND" {
            if data_len != 0 || !saw_idat || chunk_end != bytes.len() {
                return Err(format!("{label} PNG 结束分块或数据不完整"));
            }
            saw_iend = true;
            offset = chunk_end;
            break;
        } else if chunk_type[0].is_ascii_uppercase()
            && chunk_type != b"PLTE"
            && chunk_type != b"IHDR"
        {
            return Err(format!("{label} PNG 包含未知关键分块"));
        }
        offset = chunk_end;
    }

    let Some((width, height)) = dimensions else {
        return Err(format!("{label} PNG 缺少有效 IHDR"));
    };
    if !saw_idat || !saw_iend || offset != bytes.len() {
        return Err(format!("{label} PNG 文件不完整"));
    }
    Ok((width, height))
}

/// 校验客户端重编码后的方形 PNG 头像，拒绝伪装扩展名、超限尺寸和截断文件。
pub fn validate_avatar_png(bytes: &[u8]) -> Result<(u32, u32), String> {
    validate_png_with_bounds(bytes, AVATAR_MAX_BYTES, AVATAR_MAX_DIMENSION, true, "头像")
}

/// 校验静态 PNG 贴纸（允许非方形，严格检查 IHDR、尺寸、CRC 与结束分块）。
pub fn validate_sticker_png(bytes: &[u8]) -> Result<(u32, u32), String> {
    validate_png_with_bounds(
        bytes,
        STICKER_MAX_BYTES,
        STICKER_MAX_DIMENSION,
        false,
        "贴纸",
    )
}

pub fn valid_avatar_sha256(sha256: &str) -> bool {
    sha256.len() == 64
        && sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
pub(crate) fn test_avatar_png(width: u32, height: u32) -> Vec<u8> {
    use base64::engine::general_purpose::STANDARD as B64;
    use base64::Engine;

    let mut bytes = B64
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
        .unwrap();
    bytes[16..20].copy_from_slice(&width.to_be_bytes());
    bytes[20..24].copy_from_slice(&height.to_be_bytes());
    let crc = png_crc32(&bytes[12..29]);
    bytes[29..33].copy_from_slice(&crc.to_be_bytes());
    bytes
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AvatarMeta {
    #[serde(default, rename = "avatar_sha256")]
    pub sha256: Option<String>,
    #[serde(default, rename = "avatar_mime")]
    pub mime: Option<String>,
    #[serde(default, rename = "avatar_size")]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoicePacket {
    pub id: String,
    #[serde(default)]
    pub serial: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_to: Option<u64>,
    pub roster: String,
    pub group: Option<String>,
    pub action: String,
    pub ts: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdp: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum SocialControl {
    Voice {
        packet: VoicePacket,
    },
    FriendInvite {
        display_name: String,
        email_claim: Option<String>,
        #[serde(flatten)]
        avatar: AvatarMeta,
        #[serde(default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        avatar_data_b64: Option<String>,
        ts: i64,
    },
    FriendAccept {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_bot: bool,
        display_name: String,
        email_claim: Option<String>,
        #[serde(flatten)]
        avatar: AvatarMeta,
        #[serde(default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        avatar_data_b64: Option<String>,
        ts: i64,
    },
    ProfileUpdate {
        version: i64,
        display_name: String,
        #[serde(flatten)]
        avatar: AvatarMeta,
        #[serde(default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        avatar_data_b64: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_bot: bool,
        ts: i64,
        sig_hex: String,
    },
    ProfileRequest {
        ts: i64,
    },
    DeliveryReceipt {
        message_id: String,
    },
    /// 统一媒体补发请求：`missing_chunks` 为 `None` 时请求完整媒体（乐观引用未命中），
    /// 为 `Some(indices)` 时仅选择性补发缺失分片。
    MediaFetch {
        message_id: String,
        sha256: String,
        #[serde(default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        missing_chunks: Option<Vec<u16>>,
        ts: i64,
    },
    AvatarRequest {
        sha256: String,
        #[serde(default)]
        group_id: Option<String>,
        ts: i64,
    },
    AvatarChunk {
        sha256: String,
        group_id: Option<String>,
        size: usize,
        index: usize,
        data: String,
    },
    AvatarResponse {
        sha256: String,
        avatar_mime: String,
        avatar_size: u64,
        avatar_data_b64: String,
        #[serde(default)]
        group_id: Option<String>,
        ts: i64,
    },
    GroupInvite {
        group_id: String,
        title: String,
        owner_pubkey: String,
        members: Vec<String>,
        version: i64,
        #[serde(flatten)]
        avatar: AvatarMeta,
        #[serde(default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        avatar_data_b64: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permissions: Option<GroupPermissions>,
        ts: i64,
        sig_hex: String,
    },
    GroupUpdate {
        group_id: String,
        title: String,
        owner_pubkey: String,
        members: Vec<String>,
        version: i64,
        disbanded: bool,
        #[serde(flatten)]
        avatar: AvatarMeta,
        #[serde(default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        avatar_data_b64: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permissions: Option<GroupPermissions>,
        ts: i64,
        sig_hex: String,
    },
    GroupLeave {
        group_id: String,
        member_pubkey: String,
        ts: i64,
    },
    MessageEdit {
        conversation_id: String,
        #[serde(default)]
        group_id: Option<String>,
        message_id: String,
        new_body: String,
        edited_at: i64,
    },
    MessageRecall {
        conversation_id: String,
        #[serde(default)]
        group_id: Option<String>,
        message_id: String,
        recalled_at: i64,
    },
    MessageReaction {
        conversation_id: String,
        #[serde(default)]
        group_id: Option<String>,
        message_id: String,
        emoji: String,
        remove: bool,
        ts: i64,
    },
    ReadReceipt {
        conversation_id: String,
        up_to_ts: i64,
        up_to_id: String,
    },
    Typing {
        conversation_id: String,
        #[serde(default)]
        group_id: Option<String>,
        ts: i64,
    },
}

/// 生成不可预测的 128 位随机群 ID（绝不由群名/时间/成员哈希推导）。
pub fn random_group_id() -> String {
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

pub fn profile_update_digest(
    pubkey_hex: &str,
    version: i64,
    display_name: &str,
    avatar_sha256: Option<&str>,
    ts: i64,
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"qqectomy-profile-v1");
    h.update(pubkey_hex.as_bytes());
    h.update(version.to_be_bytes());
    h.update(display_name.as_bytes());
    h.update(avatar_sha256.unwrap_or("").as_bytes());
    h.update(ts.to_be_bytes());
    h.finalize().into()
}

pub fn sign_profile_update(
    kp: &EchoKeyPair,
    version: i64,
    display_name: String,
    avatar_sha256: Option<String>,
    ts: i64,
) -> Result<SocialControl, String> {
    sign_profile_update_with_avatar(
        kp,
        version,
        display_name,
        avatar_sha256,
        None,
        None,
        None,
        ts,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn sign_profile_update_with_avatar(
    kp: &EchoKeyPair,
    version: i64,
    display_name: String,
    avatar_sha256: Option<String>,
    avatar_mime: Option<String>,
    avatar_size: Option<u64>,
    avatar_data_b64: Option<String>,
    ts: i64,
) -> Result<SocialControl, String> {
    let digest = profile_update_digest(
        &kp.pubkey_hex(),
        version,
        &display_name,
        avatar_sha256.as_deref(),
        ts,
    );
    let sig_hex = kp.sign_schnorr(&digest).map_err(|e| e.to_string())?;
    Ok(SocialControl::ProfileUpdate {
        version,
        display_name,
        avatar: AvatarMeta {
            sha256: avatar_sha256,
            mime: avatar_mime,
            size: avatar_size,
        },
        avatar_data_b64,
        is_bot: false,
        ts,
        sig_hex,
    })
}

pub fn sign_bot_profile_update(
    kp: &EchoKeyPair,
    version: i64,
    display_name: String,
    ts: i64,
) -> Result<SocialControl, String> {
    sign_bot_profile_update_with_avatar(kp, version, display_name, AvatarMeta::default(), None, ts)
}

pub fn sign_bot_profile_update_with_avatar(
    kp: &EchoKeyPair,
    version: i64,
    display_name: String,
    avatar: AvatarMeta,
    avatar_data_b64: Option<String>,
    ts: i64,
) -> Result<SocialControl, String> {
    let digest = profile_update_digest(
        &kp.pubkey_hex(),
        version,
        &display_name,
        avatar.sha256.as_deref(),
        ts,
    );
    let sig_hex = kp.sign_schnorr(&digest).map_err(|e| e.to_string())?;
    Ok(SocialControl::ProfileUpdate {
        version,
        display_name,
        avatar,
        avatar_data_b64,
        is_bot: true,
        ts,
        sig_hex,
    })
}

pub fn verify_profile_update(
    sender_pubkey: &str,
    version: i64,
    display_name: &str,
    avatar_sha256: Option<&str>,
    ts: i64,
    sig_hex: &str,
) -> bool {
    let digest = profile_update_digest(sender_pubkey, version, display_name, avatar_sha256, ts);
    verify_schnorr(sender_pubkey, &digest, sig_hex)
}

#[allow(clippy::too_many_arguments)]
pub fn group_state_digest(
    group_id: &str,
    title: &str,
    owner_pubkey: &str,
    members: &[String],
    version: i64,
    disbanded: bool,
    avatar_sha256: Option<&str>,
    ts: i64,
) -> [u8; 32] {
    group_state_digest_full(
        group_id,
        title,
        owner_pubkey,
        members,
        version,
        disbanded,
        avatar_sha256,
        None,
        ts,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn group_state_digest_full(
    group_id: &str,
    title: &str,
    owner_pubkey: &str,
    members: &[String],
    version: i64,
    disbanded: bool,
    avatar_sha256: Option<&str>,
    permissions: Option<&GroupPermissions>,
    ts: i64,
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"qqectomy-group-v1");
    h.update(group_id.as_bytes());
    h.update(title.as_bytes());
    h.update(owner_pubkey.as_bytes());
    for m in members {
        h.update(m.as_bytes());
        h.update(b"\n");
    }
    // 仅携带群头像时扩展摘要，保持与旧版无头像群状态签名的兼容
    if let Some(sha) = avatar_sha256 {
        h.update(b"avatar:");
        h.update(sha.as_bytes());
        h.update(b"\n");
    }
    // 仅携带非空群权限时扩展摘要，保证默认/旧版群控签名 100% 字节级兼容
    if let Some(p) = permissions {
        h.update(b"perms:v1\n");
        h.update([
            u8::from(p.send_messages),
            u8::from(p.send_media),
            u8::from(p.mention_all),
            u8::from(p.start_voice),
        ]);
        h.update(p.slow_mode_secs.to_be_bytes());
        let mut admins: Vec<&str> = p.admins.iter().map(String::as_str).collect();
        admins.sort_unstable();
        for a in admins {
            h.update(b"admin:");
            h.update(a.as_bytes());
            h.update(b"\n");
        }
        for (pk, until) in &p.muted_members {
            h.update(b"mute:");
            h.update(pk.as_bytes());
            h.update(b"=");
            h.update(until.to_be_bytes());
            h.update(b"\n");
        }
    }
    h.update(version.to_be_bytes());
    h.update([if disbanded { 1 } else { 0 }]);
    h.update(ts.to_be_bytes());
    h.finalize().into()
}

#[allow(clippy::too_many_arguments)]
fn sign_group_ctrl_full(
    signer: &EchoKeyPair,
    owner_pubkey: String,
    group_id: String,
    title: String,
    members: Vec<String>,
    version: i64,
    disbanded: Option<bool>,
    avatar_sha256: Option<String>,
    avatar_mime: Option<String>,
    avatar_size: Option<u64>,
    avatar_data_b64: Option<String>,
    permissions: Option<GroupPermissions>,
    ts: i64,
) -> Result<SocialControl, String> {
    let perms = permissions.filter(|p| !p.is_default());
    let digest = group_state_digest_full(
        &group_id,
        &title,
        &owner_pubkey,
        &members,
        version,
        disbanded.unwrap_or(false),
        avatar_sha256.as_deref(),
        perms.as_ref(),
        ts,
    );
    let sig_hex = signer.sign_schnorr(&digest).map_err(|e| e.to_string())?;
    let avatar = AvatarMeta {
        sha256: avatar_sha256,
        mime: avatar_mime,
        size: avatar_size,
    };
    Ok(match disbanded {
        None => SocialControl::GroupInvite {
            group_id,
            title,
            owner_pubkey,
            members,
            version,
            avatar,
            avatar_data_b64,
            permissions: perms,
            ts,
            sig_hex,
        },
        Some(disbanded) => SocialControl::GroupUpdate {
            group_id,
            title,
            owner_pubkey,
            members,
            version,
            disbanded,
            avatar,
            avatar_data_b64,
            permissions: perms,
            ts,
            sig_hex,
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn sign_group_ctrl(
    owner: &EchoKeyPair,
    group_id: String,
    title: String,
    members: Vec<String>,
    version: i64,
    disbanded: Option<bool>,
    avatar_sha256: Option<String>,
    avatar_mime: Option<String>,
    avatar_size: Option<u64>,
    avatar_data_b64: Option<String>,
    ts: i64,
) -> Result<SocialControl, String> {
    sign_group_ctrl_full(
        owner,
        owner.pubkey_hex(),
        group_id,
        title,
        members,
        version,
        disbanded,
        avatar_sha256,
        avatar_mime,
        avatar_size,
        avatar_data_b64,
        None,
        ts,
    )
}

pub fn sign_group_invite(
    owner: &EchoKeyPair,
    group_id: String,
    title: String,
    members: Vec<String>,
    version: i64,
    ts: i64,
) -> Result<SocialControl, String> {
    sign_group_invite_with_avatar(
        owner, group_id, title, members, version, None, None, None, None, ts,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn sign_group_invite_with_avatar(
    owner: &EchoKeyPair,
    group_id: String,
    title: String,
    members: Vec<String>,
    version: i64,
    avatar_sha256: Option<String>,
    avatar_mime: Option<String>,
    avatar_size: Option<u64>,
    avatar_data_b64: Option<String>,
    ts: i64,
) -> Result<SocialControl, String> {
    sign_group_ctrl(
        owner,
        group_id,
        title,
        members,
        version,
        None,
        avatar_sha256,
        avatar_mime,
        avatar_size,
        avatar_data_b64,
        ts,
    )
}

pub fn sign_group_update(
    owner: &EchoKeyPair,
    group_id: String,
    title: String,
    members: Vec<String>,
    version: i64,
    disbanded: bool,
    ts: i64,
) -> Result<SocialControl, String> {
    sign_group_update_with_avatar(
        owner, group_id, title, members, version, disbanded, None, None, None, None, ts,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn sign_group_update_with_avatar(
    owner: &EchoKeyPair,
    group_id: String,
    title: String,
    members: Vec<String>,
    version: i64,
    disbanded: bool,
    avatar_sha256: Option<String>,
    avatar_mime: Option<String>,
    avatar_size: Option<u64>,
    avatar_data_b64: Option<String>,
    ts: i64,
) -> Result<SocialControl, String> {
    sign_group_ctrl(
        owner,
        group_id,
        title,
        members,
        version,
        Some(disbanded),
        avatar_sha256,
        avatar_mime,
        avatar_size,
        avatar_data_b64,
        ts,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn sign_group_update_full(
    signer: &EchoKeyPair,
    owner_pubkey: String,
    group_id: String,
    title: String,
    members: Vec<String>,
    version: i64,
    disbanded: bool,
    avatar_sha256: Option<String>,
    permissions: Option<GroupPermissions>,
    ts: i64,
) -> Result<SocialControl, String> {
    sign_group_ctrl_full(
        signer,
        owner_pubkey,
        group_id,
        title,
        members,
        version,
        Some(disbanded),
        avatar_sha256,
        None,
        None,
        None,
        permissions,
        ts,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn verify_group_state_sig(
    sender_pubkey: &str,
    group_id: &str,
    title: &str,
    owner_pubkey: &str,
    members: &[String],
    version: i64,
    disbanded: bool,
    ts: i64,
    sig_hex: &str,
) -> bool {
    verify_group_state_sig_with_avatar(
        sender_pubkey,
        group_id,
        title,
        owner_pubkey,
        members,
        version,
        disbanded,
        None,
        ts,
        sig_hex,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn verify_group_state_sig_with_avatar(
    sender_pubkey: &str,
    group_id: &str,
    title: &str,
    owner_pubkey: &str,
    members: &[String],
    version: i64,
    disbanded: bool,
    avatar_sha256: Option<&str>,
    ts: i64,
    sig_hex: &str,
) -> bool {
    verify_group_state_sig_full(
        sender_pubkey,
        group_id,
        title,
        owner_pubkey,
        members,
        version,
        disbanded,
        avatar_sha256,
        None,
        false,
        ts,
        sig_hex,
    )
}

/// 完整群控验签：支持携带 `GroupPermissions` 与原群主签发的群主转让（`allow_owner_transfer = true` 时允许 `sender_pubkey != owner_pubkey`，由原群主用自身私钥签署新的 `owner_pubkey`）。
#[allow(clippy::too_many_arguments)]
pub fn verify_group_state_sig_full(
    sender_pubkey: &str,
    group_id: &str,
    title: &str,
    owner_pubkey: &str,
    members: &[String],
    version: i64,
    disbanded: bool,
    avatar_sha256: Option<&str>,
    permissions: Option<&GroupPermissions>,
    allow_owner_transfer: bool,
    ts: i64,
    sig_hex: &str,
) -> bool {
    if !allow_owner_transfer && sender_pubkey != owner_pubkey {
        return false;
    }
    let digest = group_state_digest_full(
        group_id,
        title,
        owner_pubkey,
        members,
        version,
        disbanded,
        avatar_sha256,
        permissions,
        ts,
    );
    verify_schnorr(sender_pubkey, &digest, sig_hex)
}

/// 校验签名群状态本身是否满足统一不变式，防止恶意群主或伪造消息写入异常成员表。
pub fn valid_group_state_members(owner_pubkey: &str, members: &[String], disbanded: bool) -> bool {
    if disbanded {
        return members.is_empty();
    }
    if members.is_empty() || members.len() > GROUP_MAX_MEMBERS {
        return false;
    }
    if !valid_avatar_sha256(owner_pubkey) || !members.iter().any(|m| m == owner_pubkey) {
        return false;
    }
    let mut seen = HashSet::with_capacity(members.len());
    members.iter().all(|m| {
        let valid_member = valid_avatar_sha256(m)
            || (!m.starts_with("avatar:")
                && m.contains('@')
                && !m.chars().any(char::is_whitespace)
                && parse_mailbox(m, None, "群成员").is_ok());
        valid_member && seen.insert(m.as_str())
    })
}

/// 统一规范化群成员列表：
/// - 始终将群主/自己放在首位，所有端对 `members.len()`（含自己）保持完全一致；
/// - 自动忽略重复项与自己（含自己邮箱），单成员出错精确定位到具体输入；
/// - 强制校验 `<= GROUP_MAX_MEMBERS`（10 人含自己）。
pub fn normalize_group_members(
    owner_pubkey: &str,
    my_email: Option<&str>,
    raw_members: &[String],
) -> Result<Vec<String>, String> {
    let my_em_lower = my_email
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let mut out = vec![owner_pubkey.to_string()];

    for raw in raw_members {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let normalized = if t.contains('@') || t.contains('＠') {
            let cleaned = sanitize_email_address(t, None).to_lowercase();
            parse_mailbox(&cleaned, None, &format!("群成员「{t}」")).map_err(|e| e.to_string())?;
            if my_em_lower.as_deref() == Some(cleaned.as_str()) {
                continue;
            }
            cleaned
        } else {
            let pk = parse_pubkey(t).map_err(|e| format!("群成员「{t}」公钥无效: {e}"))?;
            hex::encode(pk)
        };
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }

    if out.len() < 2 {
        return Err("请至少添加 1 位其他有效群成员".to_string());
    }
    if out.len() > GROUP_MAX_MEMBERS {
        return Err(format!(
            "加密小群上限为 {GROUP_MAX_MEMBERS} 人（含自己），当前已选 {} 人",
            out.len()
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_control_signature_verifies_owner_and_rejects_forgery() {
        let owner = EchoKeyPair::generate();
        let intruder = EchoKeyPair::generate();
        let members = vec![owner.pubkey_hex(), intruder.pubkey_hex()];
        let gid = random_group_id();
        assert_eq!(gid.len(), 32);
        assert_ne!(gid, random_group_id());

        let ctrl = sign_group_update(
            &owner,
            gid.clone(),
            "研发小群".to_string(),
            members.clone(),
            2,
            false,
            1700000010,
        )
        .unwrap();
        if let SocialControl::GroupUpdate {
            group_id,
            title,
            owner_pubkey,
            members,
            version,
            disbanded,
            ts,
            sig_hex,
            ..
        } = ctrl
        {
            assert!(verify_group_state_sig(
                &owner.pubkey_hex(),
                &group_id,
                &title,
                &owner_pubkey,
                &members,
                version,
                disbanded,
                ts,
                &sig_hex
            ));
            // 冒充群主发送被拒
            assert!(!verify_group_state_sig(
                &intruder.pubkey_hex(),
                &group_id,
                &title,
                &owner_pubkey,
                &members,
                version,
                disbanded,
                ts,
                &sig_hex
            ));
            // 篡改群名被拒
            assert!(!verify_group_state_sig(
                &owner.pubkey_hex(),
                &group_id,
                "被篡改的群名",
                &owner_pubkey,
                &members,
                version,
                disbanded,
                ts,
                &sig_hex
            ));
        } else {
            panic!("expected GroupUpdate");
        }
    }

    #[test]
    fn normalize_group_members_enforces_owner_dedup_and_10_limit() {
        let owner = EchoKeyPair::generate();
        let peer = EchoKeyPair::generate();
        let res = normalize_group_members(
            &owner.pubkey_hex(),
            Some("me@qq.com"),
            &[
                owner.npub(),
                "me@qq.com".to_string(),
                peer.npub(),
                peer.pubkey_hex(),
                "friend@qq.com".to_string(),
            ],
        )
        .unwrap();
        // 包含群主 + 1 个去重后的 peer + 1 个邮箱成员 = 3 人
        assert_eq!(res.len(), 3);
        assert_eq!(res[0], owner.pubkey_hex());

        // 超过 10 人上限被拒
        let too_many: Vec<String> = (0..10).map(|i| format!("u{i}@qq.com")).collect();
        let err = normalize_group_members(&owner.pubkey_hex(), None, &too_many).unwrap_err();
        assert!(err.contains("上限"));
    }

    #[test]
    fn valid_group_state_rejects_missing_owner_duplicates_and_overflow() {
        let owner = EchoKeyPair::generate();
        let owner_pk = owner.pubkey_hex();
        let peer = EchoKeyPair::generate().pubkey_hex();

        assert!(valid_group_state_members(
            &owner_pk,
            &[owner_pk.clone(), peer.clone()],
            false
        ));
        assert!(!valid_group_state_members(
            &owner_pk,
            &[peer.clone()],
            false
        ));
        assert!(!valid_group_state_members(
            &owner_pk,
            &[owner_pk.clone(), owner_pk.clone()],
            false
        ));
        let too_many: Vec<String> = (0..GROUP_MAX_MEMBERS)
            .map(|i| format!("peer-{i}"))
            .chain(std::iter::once(owner_pk.clone()))
            .collect();
        assert!(!valid_group_state_members(&owner_pk, &too_many, false));
        assert!(valid_group_state_members(&owner_pk, &[], true));
        assert!(!valid_group_state_members(
            &owner_pk,
            &[owner_pk.clone()],
            true
        ));
    }

    #[test]
    fn avatar_png_validation_rejects_oversize_non_square_and_truncated() {
        assert_eq!(validate_avatar_png(&test_avatar_png(64, 64)), Ok((64, 64)));
        assert!(validate_avatar_png(&test_avatar_png(64, 32)).is_err());
        assert!(validate_avatar_png(&test_avatar_png(1024, 1024)).is_err());
        let mut bad_crc = test_avatar_png(64, 64);
        bad_crc[29] ^= 1;
        assert!(validate_avatar_png(&bad_crc).is_err());
        let mut missing_pixels = test_avatar_png(64, 64);
        let idat_offset = 33;
        missing_pixels.drain(idat_offset..idat_offset + 23);
        assert!(validate_avatar_png(&missing_pixels).is_err());
        let mut trailing = test_avatar_png(64, 64);
        trailing.push(0);
        assert!(validate_avatar_png(&trailing).is_err());
        let mut bad_magic = test_avatar_png(64, 64);
        bad_magic[0] = 0;
        assert!(validate_avatar_png(&bad_magic).is_err());
        let mut truncated = test_avatar_png(64, 64);
        truncated.truncate(30);
        assert!(validate_avatar_png(&truncated).is_err());
        assert!(validate_avatar_png(&vec![0u8; AVATAR_MAX_BYTES + 1]).is_err());
        assert!(valid_avatar_sha256(&"a".repeat(64)));
        assert!(!valid_avatar_sha256(&"A".repeat(64)));
    }

    #[test]
    fn social_control_deserializes_payloads_without_avatar_fields() {
        let invite: SocialControl = serde_json::from_str(
            r#"{"t":"friend_invite","display_name":"Alice","email_claim":null,"ts":1}"#,
        )
        .unwrap();
        assert!(matches!(invite, SocialControl::FriendInvite { .. }));
        let accept: SocialControl = serde_json::from_str(
            r#"{"t":"friend_accept","display_name":"Bob","email_claim":null,"ts":2}"#,
        )
        .unwrap();
        assert!(matches!(accept, SocialControl::FriendAccept { .. }));
        let profile: SocialControl = serde_json::from_str(
            r#"{"t":"profile_update","version":1,"display_name":"Alice","ts":3,"sig_hex":"00"}"#,
        )
        .unwrap();
        let wire = serde_json::to_value(&profile).unwrap();
        assert_eq!(wire["t"], "profile_update");
        assert!(wire.get("avatar").is_none());
        assert!(wire.get("avatar_data_b64").is_none());
        for key in ["avatar_sha256", "avatar_mime", "avatar_size"] {
            assert_eq!(wire.get(key), Some(&serde_json::Value::Null));
        }
        assert!(matches!(
            profile,
            SocialControl::ProfileUpdate {
                avatar: AvatarMeta { sha256: None, .. },
                ..
            }
        ));
    }

    #[test]
    fn signed_profile_update_carries_avatar_payload_without_changing_digest() {
        let kp = EchoKeyPair::generate();
        let sha = "b".repeat(64);
        let ctrl = sign_profile_update_with_avatar(
            &kp,
            7,
            "头像测试".to_string(),
            Some(sha.clone()),
            Some(AVATAR_MIME_PNG.to_string()),
            Some(512),
            Some("ZGF0YQ==".to_string()),
            1700000500,
        )
        .unwrap();
        let wire = serde_json::to_value(&ctrl).unwrap();
        assert_eq!(wire["avatar_sha256"], sha.as_str());
        assert_eq!(wire["avatar_mime"], AVATAR_MIME_PNG);
        assert_eq!(wire["avatar_size"], 512);
        let ctrl: SocialControl = serde_json::from_value(wire).unwrap();
        match ctrl {
            SocialControl::ProfileUpdate {
                version,
                display_name,
                avatar:
                    AvatarMeta {
                        sha256: avatar_sha256,
                        mime: avatar_mime,
                        size: avatar_size,
                    },
                avatar_data_b64,
                is_bot: _,
                ts,
                sig_hex,
            } => {
                assert_eq!(version, 7);
                assert_eq!(display_name, "头像测试");
                assert_eq!(avatar_sha256.as_deref(), Some(sha.as_str()));
                assert_eq!(avatar_mime.as_deref(), Some(AVATAR_MIME_PNG));
                assert_eq!(avatar_size, Some(512));
                assert_eq!(avatar_data_b64.as_deref(), Some("ZGF0YQ=="));
                assert!(verify_profile_update(
                    &kp.pubkey_hex(),
                    version,
                    &display_name,
                    avatar_sha256.as_deref(),
                    ts,
                    &sig_hex,
                ));
            }
            _ => panic!("expected ProfileUpdate"),
        }
    }
}
