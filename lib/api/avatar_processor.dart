/// 头像本地预处理：限制输入体积与像素数，中心裁剪为方形 PNG，并自动压到
/// Nostr 加密内嵌的小内容上限以内。重编码会移除 EXIF 等原文件元数据。
library;

import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';
import 'dart:ui' as ui;

const int kAvatarMaxInlineBytes = 28 * 1024;
const int kStickerMaxInlineBytes = 96 * 1024;
const int kStickerHardMaxBytes = 512 * 1024;
const List<int> _kAvatarOutputEdges = <int>[256, 224, 192, 160, 128, 112, 96, 80, 64];
const List<int> _kStickerOutputEdges = <int>[768, 640, 512, 448, 384];

bool _isSupportedBitmap(Uint8List b) =>
    b.length >= 12 &&
    ((b[0] == 0x89 && b[1] == 0x50 && b[2] == 0x4E && b[3] == 0x47 &&
          b[4] == 0x0D && b[5] == 0x0A && b[6] == 0x1A && b[7] == 0x0A) ||
        (b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF) ||
        (b[0] == 0x52 && b[1] == 0x49 && b[2] == 0x46 && b[3] == 0x46 &&
            b[8] == 0x57 && b[9] == 0x45 && b[10] == 0x42 && b[11] == 0x50));

Future<ui.Image> _decodeBoundedBitmap(
  String path, {
  required int maxBytes,
  required int maxDim,
  required int maxPixels,
  int decodeMaxEdge = 512,
  required String sizeError,
  required String formatError,
  required String dimError,
  required String parseError,
}) async {
  final file = File(path);
  final length = await file.length();
  if (length <= 0 || length > maxBytes) throw FormatException(sizeError);
  final source = await file.readAsBytes();
  if (!_isSupportedBitmap(source)) throw FormatException(formatError);

  final buffer = await ui.ImmutableBuffer.fromUint8List(source);
  ui.ImageDescriptor? descriptor;
  ui.Codec? codec;
  try {
    descriptor = await ui.ImageDescriptor.encoded(buffer);
    final w = descriptor.width;
    final h = descriptor.height;
    if (w <= 0 || h <= 0 || w > maxDim || h > maxDim || w * h > maxPixels) {
      throw FormatException(dimError);
    }
    final scaled = math.min(math.max(w, h), decodeMaxEdge);
    codec = await descriptor.instantiateCodec(
      targetWidth: w >= h ? scaled : null,
      targetHeight: h > w ? scaled : null,
    );
    return (await codec.getNextFrame()).image;
  } on FormatException {
    rethrow;
  } on Object {
    throw FormatException(parseError);
  } finally {
    codec?.dispose();
    descriptor?.dispose();
    buffer.dispose();
  }
}

Future<Uint8List> _encodeRectPng(
  ui.Image source,
  ui.Rect src,
  int width,
  int height,
  String encodeError,
) async {
  final recorder = ui.PictureRecorder();
  ui.Canvas(recorder).drawImageRect(
    source,
    src,
    ui.Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
    ui.Paint()
      ..isAntiAlias = true
      ..filterQuality = ui.FilterQuality.high,
  );
  final picture = recorder.endRecording();
  ui.Image? output;
  try {
    output = await picture.toImage(width, height);
    final data = await output.toByteData(format: ui.ImageByteFormat.png);
    if (data == null) throw FormatException(encodeError);
    return data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes);
  } finally {
    output?.dispose();
    picture.dispose();
  }
}

Future<Uint8List> normalizeAvatarFile(String path) async {
  final image = await _decodeBoundedBitmap(
    path,
    maxBytes: 12 * 1024 * 1024,
    maxDim: 8192,
    maxPixels: 25 * 1000 * 1000,
    sizeError: '头像源文件需小于 12MB',
    formatError: '仅支持 PNG、JPEG 或 WebP 位图头像',
    dimError: '头像图片尺寸过大',
    parseError: '无法解析头像图片',
  );
  try {
    final side = math.min(image.width, image.height).toDouble();
    final src = ui.Rect.fromLTWH(
      (image.width - side) / 2,
      (image.height - side) / 2,
      side,
      side,
    );
    for (final edge in _kAvatarOutputEdges) {
      final png = await _encodeRectPng(image, src, edge, edge, '头像编码失败');
      if (png.length <= kAvatarMaxInlineBytes) return png;
    }
  } finally {
    image.dispose();
  }
  throw const FormatException('头像压缩后仍超过 28KB，请选择更简单的图片');
}

/// 将用户选择的图片等比缩放（保底 384px、最高 768px）编码为贴纸 PNG（兜底实现；常规导入由 Rust 智能编码处理）。
Future<Uint8List> normalizeStickerFile(String path) async {
  final image = await _decodeBoundedBitmap(
    path,
    maxBytes: 48 * 1024 * 1024,
    maxDim: 16384,
    maxPixels: 40 * 1000 * 1000,
    decodeMaxEdge: 768,
    sizeError: '贴纸源图需小于 48MB',
    formatError: '仅支持 PNG、JPEG 或 WebP 图片作为贴纸',
    dimError: '贴纸图片尺寸过大',
    parseError: '无法解析贴纸图片',
  );
  Uint8List? bestUnderHardLimit;
  try {
    final src = ui.Rect.fromLTWH(0, 0, image.width.toDouble(), image.height.toDouble());
    final longest = math.max(image.width, image.height);
    for (final edge in _kStickerOutputEdges) {
      final scale = math.min(1.0, edge / longest);
      final png = await _encodeRectPng(
        image,
        src,
        math.max(1, (image.width * scale).round()),
        math.max(1, (image.height * scale).round()),
        '贴纸编码失败',
      );
      if (png.length <= kStickerMaxInlineBytes) return png;
      if (png.length <= kStickerHardMaxBytes &&
          (bestUnderHardLimit == null || png.length < bestUnderHardLimit.length)) {
        bestUnderHardLimit = png;
      }
    }
  } finally {
    image.dispose();
  }
  if (bestUnderHardLimit != null) return bestUnderHardLimit;
  throw const FormatException('贴纸压缩后仍超过 512KB，请选择更简洁的图片');
}
