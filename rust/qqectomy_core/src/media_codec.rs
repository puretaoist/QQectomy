//! 纯 Rust 图片与表情包智能预处理模块（零 C 依赖）：
//! - 剥离 EXIF 前先读取并应用 EXIF Orientation，防止手机竖拍照片旋转错误
//! - 动图 GIF 与动态 WebP（含 `ANIM`/`ANMF` 块）在体积合规时原样直通，避免被压成静态首帧
//! - 表情包策略：最长边 768px、推荐 ≤ 96 KiB、上限 512 KiB；透明/简图走 PNG（最低 384px 保中文清晰），
//!   不透明真人配字走 JPEG Q90→Q85，原生合规静态 WebP 直接直通
//! - 普通聊天图片策略：默认最长边 1280px、目标 ≤ 150 KiB（不透明走 JPEG Q82），支持原图直发跳过重编码

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    DynamicImage, ExtendedColorType, GenericImageView, ImageDecoder, ImageEncoder, ImageFormat,
    ImageReader,
};
use std::io::{Cursor, Read, Write};

pub const LOTTIE_STICKER_MIME: &str = "application/x-tgsticker";
const LOTTIE_MAX_UNCOMPRESSED_BYTES: usize = 2 * 1024 * 1024;

pub const STICKER_TARGET_BYTES: usize = 96 * 1024;
pub const STICKER_MAX_BYTES: usize = 512 * 1024;
pub const STICKER_MAX_EDGE: u32 = 768;
const STICKER_OUTPUT_EDGES: &[u32] = &[768, 640, 512, 448, 384];
const STICKER_JPEG_QUALITIES: &[u8] = &[90, 88, 85];

pub const CHAT_IMAGE_MAX_EDGE: u32 = 1280;
pub const CHAT_IMAGE_TARGET_BYTES: usize = 150 * 1024;
const CHAT_IMAGE_NOSTR_FAST_BYTES: usize = 128 * 1024;
const AVATAR_MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
const AVATAR_OUTPUT_EDGES: &[u32] = &[256, 224, 192, 160, 128, 112, 96, 80, 64];
const MAX_INPUT_IMAGE_DIM: u32 = 16_384;
const MAX_INPUT_IMAGE_PIXELS: u64 = 40_000_000;

#[derive(Debug, Clone)]
pub struct PreparedMedia {
    pub bytes: Vec<u8>,
    pub ext: &'static str,
    pub mime: &'static str,
}

impl PreparedMedia {
    fn new(bytes: Vec<u8>, ext: &'static str, mime: &'static str) -> Self {
        Self { bytes, ext, mime }
    }
}

/// 检测是否为 GIF87a / GIF89a。
pub fn is_gif(bytes: &[u8]) -> bool {
    bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a")
}

/// 检测是否为 RIFF WebP；返回 `(is_webp, is_animated, has_exif)`。
pub fn inspect_webp(bytes: &[u8]) -> (bool, bool, bool) {
    if bytes.len() < 16 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return (false, false, false);
    }
    let mut animated = false;
    let mut has_exif = false;
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let tag = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        if tag == b"ANIM" || tag == b"ANMF" {
            animated = true;
        } else if tag == b"EXIF" {
            has_exif = true;
        }
        let padded = chunk_len.saturating_add(chunk_len & 1);
        match pos.checked_add(padded) {
            Some(next) if next <= bytes.len() => pos = next,
            _ => break,
        }
    }
    (true, animated, has_exif)
}

/// 检测是否为 Gzip 数据流（`.tgs` 即 Gzip 压缩的 Lottie JSON）。
pub fn is_gzip(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1F && bytes[1] == 0x8B
}

fn validate_lottie_json(json_bytes: &[u8]) -> Result<(u32, u32), String> {
    if json_bytes.is_empty() || json_bytes.len() > LOTTIE_MAX_UNCOMPRESSED_BYTES {
        return Err("Lottie 动效 JSON 为空或超过 2 MiB 安全上限".to_owned());
    }
    let val: serde_json::Value =
        serde_json::from_slice(json_bytes).map_err(|_| "无效的 Lottie JSON 格式".to_owned())?;
    let Some(obj) = val.as_object() else {
        return Err("Lottie 顶层必须是 JSON 对象".to_owned());
    };
    let has_layers = obj
        .get("layers")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| !arr.is_empty());
    let fr = obj.get("fr").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let ip = obj.get("ip").and_then(|v| v.as_f64());
    let op = obj.get("op").and_then(|v| v.as_f64());
    if !has_layers || !(fr > 0.0 && fr <= 120.0) || !matches!((ip, op), (Some(a), Some(b)) if b > a)
    {
        return Err("Lottie JSON 缺少有效动画参数（layers/fr/ip/op）".to_owned());
    }
    let w = obj
        .get("w")
        .and_then(|v| v.as_f64())
        .map(|v| v.round() as u32)
        .unwrap_or(512);
    let h = obj
        .get("h")
        .and_then(|v| v.as_f64())
        .map(|v| v.round() as u32)
        .unwrap_or(512);
    if w == 0 || h == 0 || w > 2048 || h > 2048 {
        return Err("Lottie 画布尺寸超出 1..2048 安全范围".to_owned());
    }
    Ok((w, h))
}

fn decode_and_validate_tgs(bytes: &[u8]) -> Result<(u32, u32), String> {
    if !is_gzip(bytes) || bytes.len() > STICKER_MAX_BYTES {
        return Err("TGS 动效文件无效或超过 512 KiB 上限".to_owned());
    }
    let mut decoder = GzDecoder::new(Cursor::new(bytes));
    let mut decompressed = Vec::new();
    let limit = (LOTTIE_MAX_UNCOMPRESSED_BYTES + 1) as u64;
    decoder
        .by_ref()
        .take(limit)
        .read_to_end(&mut decompressed)
        .map_err(|_| "TGS Gzip 解压失败".to_owned())?;
    if decompressed.len() > LOTTIE_MAX_UNCOMPRESSED_BYTES {
        return Err("TGS 解压后超过 2 MiB 安全上限，已拒绝".to_owned());
    }
    validate_lottie_json(&decompressed)
}

fn compress_lottie_json_to_tgs(json_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let _ = validate_lottie_json(json_bytes)?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder
        .write_all(json_bytes)
        .map_err(|e| format!("Lottie Gzip 压缩失败: {e}"))?;
    let gz = encoder
        .finish()
        .map_err(|e| format!("Lottie Gzip 收尾失败: {e}"))?;
    if gz.is_empty() || gz.len() > STICKER_MAX_BYTES {
        return Err("Lottie 动效 Gzip 压缩后超过 512 KiB 上限".to_owned());
    }
    Ok(gz)
}

/// 校验接收/导入的贴纸媒体（兼容 PNG / JPEG / WebP / GIF / Gzip Lottie `.tgs`），返回 `(ext, mime, width, height)`。
pub fn validate_sticker_media(bytes: &[u8]) -> Result<(&'static str, &'static str, u32, u32), String> {
    if bytes.is_empty() || bytes.len() > STICKER_MAX_BYTES {
        return Err("贴纸文件为空或超过 512 KiB 上限".to_owned());
    }
    if is_gzip(bytes) {
        let (w, h) = decode_and_validate_tgs(bytes)?;
        return Ok(("tgs", LOTTIE_STICKER_MIME, w, h));
    }
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "无法识别贴纸图片格式".to_owned())?;
    let format = reader
        .format()
        .ok_or_else(|| "仅支持 PNG、JPEG、WebP 或 GIF 贴纸".to_owned())?;
    let (ext, mime) = match format {
        ImageFormat::Png => ("png", "image/png"),
        ImageFormat::Jpeg => ("jpg", "image/jpeg"),
        ImageFormat::WebP => ("webp", "image/webp"),
        ImageFormat::Gif => ("gif", "image/gif"),
        _ => return Err("仅支持 PNG、JPEG、WebP 或 GIF 贴纸".to_owned()),
    };
    let (w, h) = reader
        .into_dimensions()
        .map_err(|_| "贴纸图片头损坏或不受支持".to_owned())?;
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return Err("贴纸分辨率须在 1x1 到 1024x1024 之间".to_owned());
    }
    Ok((ext, mime, w, h))
}

fn decode_oriented(bytes: &[u8]) -> Result<(DynamicImage, ImageFormat), String> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "无法读取图片数据".to_owned())?;
    let format = reader
        .format()
        .ok_or_else(|| "不支持的图片格式（仅支持 PNG/JPEG/WebP/GIF）".to_owned())?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif
    ) {
        return Err("仅支持 PNG、JPEG、WebP 或 GIF 图片".to_owned());
    }
    let mut decoder = reader
        .into_decoder()
        .map_err(|_| "图片解码器初始化失败".to_owned())?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || w > MAX_INPUT_IMAGE_DIM
        || h > MAX_INPUT_IMAGE_DIM
        || u64::from(w).saturating_mul(u64::from(h)) > MAX_INPUT_IMAGE_PIXELS
    {
        return Err("图片尺寸或像素总数超出安全上限".to_owned());
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|_| "图片解码失败".to_owned())?;
    img.apply_orientation(orientation);
    Ok((img, format))
}

fn has_visible_transparency(img: &DynamicImage) -> bool {
    if !img.color().has_alpha() {
        return false;
    }
    img.to_rgba8().pixels().any(|p| p[3] < 250)
}

fn resize_if_needed(img: &DynamicImage, max_edge: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    let longest = w.max(h);
    if longest <= max_edge {
        return img.clone();
    }
    let scale = f64::from(max_edge) / f64::from(longest);
    let nw = ((f64::from(w) * scale).round() as u32).max(1);
    let nh = ((f64::from(h) * scale).round() as u32).max(1);
    img.resize_exact(nw, nh, FilterType::Lanczos3)
}

fn encode_png(img: &DynamicImage, has_alpha: bool) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    if has_alpha {
        let rgba = img.to_rgba8();
        PngEncoder::new(&mut out)
            .write_image(rgba.as_raw(), rgba.width(), rgba.height(), ExtendedColorType::Rgba8)
            .map_err(|e| format!("PNG 编码失败: {e}"))?;
    } else {
        let rgb = img.to_rgb8();
        PngEncoder::new(&mut out)
            .write_image(rgb.as_raw(), rgb.width(), rgb.height(), ExtendedColorType::Rgb8)
            .map_err(|e| format!("PNG 编码失败: {e}"))?;
    }
    Ok(out)
}

fn encode_jpeg(img: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let rgb = img.to_rgb8();
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality)
        .write_image(rgb.as_raw(), rgb.width(), rgb.height(), ExtendedColorType::Rgb8)
        .map_err(|e| format!("JPEG 编码失败: {e}"))?;
    Ok(out)
}

/// 表情包智能预处理：
/// 1. 合规 GIF / 动态 WebP 原样直通（保留动效）；
/// 2. 合规无 EXIF 静态 WebP（≤768px 且 ≤96 KiB）原样直通（避免二次劣化）；
/// 3. 其余图片应用 EXIF 方向后按最长边 ≤768px 缩放；透明图/简图走 PNG（最低保底 384px），
///    不透明真人配字优先无损 PNG（若 ≤96 KiB），否则走 JPEG Q90→Q85 优先保中文清晰度。
pub fn prepare_sticker_media(raw: &[u8]) -> Result<PreparedMedia, String> {
    if raw.is_empty() || raw.len() > 48 * 1024 * 1024 {
        return Err("贴纸源图为空或超过 48MB 上限".to_owned());
    }
    // 0. Lottie 动态表情（`.tgs` Gzip 直通；原始 `.json` 自动 Gzip 压为 `.tgs` 存储）
    if is_gzip(raw) {
        let _ = decode_and_validate_tgs(raw)?;
        return Ok(PreparedMedia::new(raw.to_vec(), "tgs", LOTTIE_STICKER_MIME));
    }
    if raw.iter().find(|b| !b.is_ascii_whitespace()).copied() == Some(b'{') {
        let gz = compress_lottie_json_to_tgs(raw)?;
        return Ok(PreparedMedia::new(gz, "tgs", LOTTIE_STICKER_MIME));
    }
    // 1. 动图校验后直通，保留所有帧。
    let (is_webp, is_anim_webp, webp_has_exif) = inspect_webp(raw);
    if is_gif(raw) || is_anim_webp {
        if raw.len() > STICKER_MAX_BYTES {
            let kind = if is_anim_webp { "WebP" } else { "GIF" };
            return Err(format!(
                "动态 {kind} 贴纸超过 512 KiB 上限，请先裁剪后再导入"
            ));
        }
        let (ext, mime, _, _) = validate_sticker_media(raw)?;
        return Ok(PreparedMedia::new(raw.to_vec(), ext, mime));
    }
    // 2. 无 EXIF 且已达标的静态 WebP 直通。
    if is_webp && !webp_has_exif && raw.len() <= STICKER_TARGET_BYTES {
        if let Ok((ext, mime, w, h)) = validate_sticker_media(raw) {
            if w.max(h) <= STICKER_MAX_EDGE {
                return Ok(PreparedMedia::new(raw.to_vec(), ext, mime));
            }
        }
    }

    let (oriented, orig_format) = decode_oriented(raw)?;
    let (ow, oh) = oriented.dimensions();
    // 原图已是小尺寸 PNG 且未超目标大小且无旋转问题时直接重编码一次即可剥离元数据；若体积更小直接返回
    let has_alpha = has_visible_transparency(&oriented);
    let mut best_under_limit: Option<PreparedMedia> = None;

    for &edge in STICKER_OUTPUT_EDGES {
        if edge > ow.max(oh) && best_under_limit.is_some() {
            continue;
        }
        let candidate = resize_if_needed(&oriented, edge);
        // 透明图或纯色/文字简图：先试 PNG（无损保锐利文字）
        let png = PreparedMedia::new(encode_png(&candidate, has_alpha)?, "png", "image/png");
        if png.bytes.len() <= STICKER_TARGET_BYTES {
            return Ok(png);
        }
        if png.bytes.len() <= STICKER_MAX_BYTES && best_under_limit.is_none() {
            best_under_limit = Some(png);
        }

        // 不透明图片（如真人照片配文字）：使用 JPEG Q90→Q85 兼顾体积与中文文字锐度
        if !has_alpha {
            for &q in STICKER_JPEG_QUALITIES {
                let jpg = PreparedMedia::new(encode_jpeg(&candidate, q)?, "jpg", "image/jpeg");
                let size = jpg.bytes.len();
                if size <= STICKER_TARGET_BYTES {
                    return Ok(jpg);
                }
                if size <= STICKER_MAX_BYTES
                    && best_under_limit
                        .as_ref()
                        .is_none_or(|prev| size < prev.bytes.len())
                {
                    best_under_limit = Some(jpg);
                }
            }
        }
    }

    // 兜底：若原图本身就是合规静态 WebP（<= 512 KiB 且 <= 768px）且比所有重编码候选更小，优先保留
    if orig_format == ImageFormat::WebP
        && !webp_has_exif
        && raw.len() <= STICKER_MAX_BYTES
        && ow.max(oh) <= STICKER_MAX_EDGE
        && best_under_limit
            .as_ref()
            .is_none_or(|prev| raw.len() < prev.bytes.len())
    {
        return Ok(PreparedMedia::new(raw.to_vec(), "webp", "image/webp"));
    }

    best_under_limit.ok_or_else(|| "贴纸压缩后仍超过 512 KiB，请选择更简洁的图片".to_owned())
}

/// 普通聊天图片默认智能压缩：最长边 1280px、优先 JPEG Q82（目标 ≤ 150 KiB），保留动图与透明图特性。
/// 返回 `Some((new_file_name, compressed_bytes))` 表示产生了更小的高清聊天图；返回 `None` 表示沿用原文件。
pub fn compress_chat_image_if_beneficial(
    file_name: &str,
    raw: &[u8],
) -> Option<(String, Vec<u8>)> {
    if raw.is_empty() || raw.len() <= CHAT_IMAGE_NOSTR_FAST_BYTES {
        return None;
    }
    // 跳过非图片扩展名或动图，避免把动图压成静态首帧
    let ext_lower = std::path::Path::new(file_name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext_lower.as_str(), "jpg" | "jpeg" | "png" | "webp") {
        return None;
    }
    if is_gif(raw) {
        return None;
    }
    let (is_webp, is_anim_webp, _) = inspect_webp(raw);
    if is_webp && is_anim_webp {
        return None;
    }

    let (oriented, _) = decode_oriented(raw).ok()?;
    let has_alpha = has_visible_transparency(&oriented);
    let resized = resize_if_needed(&oriented, CHAT_IMAGE_MAX_EDGE);
    let stem = std::path::Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("photo");

    if has_alpha {
        let png = encode_png(&resized, true).ok()?;
        if png.len() < raw.len() {
            return Some((format!("{stem}.png"), png));
        }
        return None;
    }

    let jpg82 = encode_jpeg(&resized, 82).ok()?;
    let chosen = if jpg82.len() <= CHAT_IMAGE_TARGET_BYTES {
        jpg82
    } else {
        // 若略微超过 150 KiB，仅在缩到 1080px Q82 可落入 Nostr 128 KiB 快车道时再降一档，兼顾速度与清晰度
        let medium = resize_if_needed(&oriented, 1080);
        match encode_jpeg(&medium, 82) {
            Ok(jpg_med) if jpg_med.len() <= CHAT_IMAGE_NOSTR_FAST_BYTES => jpg_med,
            _ => jpg82,
        }
    };
    if chosen.len() < raw.len() {
        Some((format!("{stem}.jpg"), chosen))
    } else {
        None
    }
}

/// 头像统一预处理（纯 Rust，含 EXIF 方向修正、中心方形裁剪与 28 KiB PNG 内嵌上限自适应）：
/// 重编码会自动剥离原图 EXIF 等敏感元数据。
pub fn prepare_avatar_png(raw: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    if raw.is_empty() || raw.len() > AVATAR_MAX_INPUT_BYTES {
        return Err("头像图片需小于 8 MB".to_owned());
    }
    let (oriented, _) = decode_oriented(raw)?;
    let (w, h) = oriented.dimensions();
    let side = w.min(h);
    let x = (w - side) / 2;
    let y = (h - side) / 2;
    let square = oriented.crop_imm(x, y, side, side);
    let has_alpha = has_visible_transparency(&square);

    for &edge in AVATAR_OUTPUT_EDGES {
        let resized = if side == edge {
            square.clone()
        } else {
            square.resize_exact(edge, edge, FilterType::Lanczos3)
        };
        let png = encode_png(&resized, has_alpha)?;
        if png.len() <= crate::social::AVATAR_MAX_BYTES {
            return Ok((png, edge, edge));
        }
    }
    // 极端高熵图片在 64x64 下仍略超限时，去掉透明通道再尝试一次 64x64 RGB8
    if has_alpha {
        let smallest = square.resize_exact(64, 64, FilterType::Lanczos3);
        let png = encode_png(&smallest, false)?;
        if png.len() <= crate::social::AVATAR_MAX_BYTES {
            return Ok((png, 64, 64));
        }
    }
    Err("头像压缩后仍超过 28 KB 上限，请更换更简洁的图片".to_owned())
}

/// 统一解析头像输入：优先从本地 `file_path` 读取并压缩，兼容旧版直接传 `data_b64`。
pub fn decode_or_prepare_avatar(
    data_b64: &str,
    file_path: Option<&str>,
) -> Result<(Vec<u8>, u32, u32), String> {
    if let Some(path) = file_path.map(str::trim).filter(|p| !p.is_empty()) {
        let meta = std::fs::metadata(path).map_err(|e| format!("无法读取头像文件: {e}"))?;
        if meta.len() == 0 || meta.len() > AVATAR_MAX_INPUT_BYTES as u64 {
            return Err("头像图片需小于 8 MB".to_owned());
        }
        let raw = std::fs::read(path).map_err(|e| format!("读取头像文件失败: {e}"))?;
        return prepare_avatar_png(&raw);
    }
    let raw = B64
        .decode(data_b64.trim())
        .map_err(|_| "头像数据不是有效 Base64".to_owned())?;
    if let Ok((w, h)) = crate::social::validate_avatar_png(&raw) {
        return Ok((raw, w, h));
    }
    prepare_avatar_png(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn make_noisy_photo(w: u32, h: u32) -> Vec<u8> {
        // 模拟真实照片：平滑渐变底色叠加非周期柔和噪点，PNG 无法靠行周期折叠，而 JPEG Q82/Q90 压缩比极高
        let mut img = image::RgbImage::new(w, h);
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        for y in 0..h {
            let yf = (y as f64 / h.max(1) as f64) * 200.0;
            for x in 0..w {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let jitter = ((seed >> 58) & 0x0F) as i32 - 8;
                let xf = (x as f64 / w.max(1) as f64) * 200.0;
                let r = (xf as i32 + jitter).clamp(0, 255) as u8;
                let g = (yf as i32 + jitter).clamp(0, 255) as u8;
                let b = (((xf + yf) * 0.5) as i32 + jitter).clamp(0, 255) as u8;
                img.put_pixel(x, y, image::Rgb([r, g, b]));
            }
        }
        encode_png(&DynamicImage::ImageRgb8(img), false).unwrap()
    }

    #[test]
    fn sticker_compression_preserves_resolution_and_uses_jpeg_for_opaque_photos() {
        let noisy_png = make_noisy_photo(900, 600);
        assert!(noisy_png.len() > STICKER_TARGET_BYTES);
        let prepared = prepare_sticker_media(&noisy_png).unwrap();
        assert_eq!(prepared.ext, "jpg");
        assert_eq!(prepared.mime, "image/jpeg");
        assert!(prepared.bytes.len() <= STICKER_MAX_BYTES);
        let (_, _, w, h) = validate_sticker_media(&prepared.bytes).unwrap();
        assert!(w <= STICKER_MAX_EDGE && h <= STICKER_MAX_EDGE);
        assert!(w >= 384);
    }

    #[test]
    fn transparent_sticker_stays_lossless_png() {
        let mut img = RgbaImage::new(400, 400);
        for y in 0..400 {
            for x in 0..400 {
                let alpha = if x < 100 { 0 } else { 255 };
                img.put_pixel(x, y, Rgba([20, 120, 220, alpha]));
            }
        }
        let png = encode_png(&DynamicImage::ImageRgba8(img), true).unwrap();
        let prepared = prepare_sticker_media(&png).unwrap();
        assert_eq!(prepared.ext, "png");
        assert_eq!(prepared.mime, "image/png");
        assert!(prepared.bytes.len() <= STICKER_TARGET_BYTES);
    }

    #[test]
    fn chat_photo_compresses_large_png_to_fast_jpeg() {
        let big = make_noisy_photo(1800, 1200);
        assert!(big.len() > 200 * 1024);
        let (new_name, compressed) =
            compress_chat_image_if_beneficial("IMG_001.png", &big).expect("should compress");
        assert_eq!(new_name, "IMG_001.jpg");
        assert!(compressed.len() < big.len());
    }

    #[test]
    fn animated_webp_chunk_detector_identifies_anim_flag() {
        let mut fake = Vec::new();
        fake.extend_from_slice(b"RIFF");
        fake.extend_from_slice(&20u32.to_le_bytes());
        fake.extend_from_slice(b"WEBP");
        fake.extend_from_slice(b"ANIM");
        fake.extend_from_slice(&6u32.to_le_bytes());
        fake.extend_from_slice(&[0u8; 6]);
        let (is_w, is_anim, has_exif) = inspect_webp(&fake);
        assert!(is_w && is_anim && !has_exif);
        for (mut raw, kind) in [(fake, "WebP"), (b"GIF89a".to_vec(), "GIF")] {
            raw.resize(STICKER_MAX_BYTES + 1, 0);
            assert_eq!(
                prepare_sticker_media(&raw).unwrap_err(),
                format!("动态 {kind} 贴纸超过 512 KiB 上限，请先裁剪后再导入")
            );
        }
    }

    #[test]
    fn lottie_json_compresses_to_tgs_and_passes_validation() {
        let sample = br#"{"v":"5.7.4","fr":60,"ip":0,"op":60,"w":512,"h":512,"layers":[{"ty":4,"nm":"dot"}]}"#;
        let prepared = prepare_sticker_media(sample).unwrap();
        assert_eq!(prepared.ext, "tgs");
        assert_eq!(prepared.mime, LOTTIE_STICKER_MIME);
        assert!(is_gzip(&prepared.bytes));
        let passthrough = prepare_sticker_media(&prepared.bytes).unwrap();
        assert_eq!(passthrough.bytes, prepared.bytes);
        let (ext, mime, w, h) = validate_sticker_media(&prepared.bytes).unwrap();
        assert_eq!(ext, "tgs");
        assert_eq!(mime, LOTTIE_STICKER_MIME);
        assert_eq!((w, h), (512, 512));
    }

    #[test]
    fn gzip_bomb_tgs_is_rejected() {
        let mut enc = GzEncoder::new(Vec::new(), Compression::best());
        // 3 MiB 全零 JSON 填充（压缩后仅 ~3 KiB，解压后超过 2 MiB 安全上限）
        enc.write_all(&vec![b' '; 3 * 1024 * 1024]).unwrap();
        let bomb = enc.finish().unwrap();
        assert!(bomb.len() < 32 * 1024);
        assert!(validate_sticker_media(&bomb).is_err());
    }

    #[test]
    fn avatar_preparation_crops_square_and_fits_inline_budget() {
        let rect_photo = make_noisy_photo(420, 260);
        let (png, w, h) = prepare_avatar_png(&rect_photo).unwrap();
        assert_eq!(w, h);
        assert!((64..=256).contains(&w));
        assert!(png.len() <= crate::social::AVATAR_MAX_BYTES);
        assert_eq!(crate::social::validate_avatar_png(&png).unwrap(), (w, h));
        assert!(prepare_avatar_png(b"not-an-image").is_err());
    }
}
