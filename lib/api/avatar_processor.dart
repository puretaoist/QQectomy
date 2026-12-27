/// 头像本地预处理：限制输入体积与像素数，中心裁剪为方形 PNG，并自动压到
/// Nostr 加密内嵌的小内容上限以内。重编码会移除 EXIF 等原文件元数据。
library;

import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';
import 'dart:ui' as ui;

const int kAvatarMaxInlineBytes = 28 * 1024;
const int _kAvatarMaxSourceBytes = 12 * 1024 * 1024;
const int _kAvatarMaxSourceDimension = 8192;
const int _kAvatarMaxSourcePixels = 25 * 1000 * 1000;
const List<int> _kAvatarOutputEdges = <int>[
  256,
  224,
  192,
  160,
  128,
  112,
  96,
  80,
  64,
];

bool _isSupportedBitmap(Uint8List bytes) {
  if (bytes.length < 12) return false;
  final png =
      bytes[0] == 0x89 &&
      bytes[1] == 0x50 &&
      bytes[2] == 0x4E &&
      bytes[3] == 0x47 &&
      bytes[4] == 0x0D &&
      bytes[5] == 0x0A &&
      bytes[6] == 0x1A &&
      bytes[7] == 0x0A;
  if (png) return true;
  final jpeg =
      bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF;
  if (jpeg) return true;
  return bytes[0] == 0x52 &&
      bytes[1] == 0x49 &&
      bytes[2] == 0x46 &&
      bytes[3] == 0x46 &&
      bytes[8] == 0x57 &&
      bytes[9] == 0x45 &&
      bytes[10] == 0x42 &&
      bytes[11] == 0x50;
}

Future<Uint8List> normalizeAvatarFile(String path) async {
  final file = File(path);
  final length = await file.length();
  if (length <= 0 || length > _kAvatarMaxSourceBytes) {
    throw const FormatException('头像源文件需小于 12MB');
  }
  final source = await file.readAsBytes();
  if (!_isSupportedBitmap(source)) {
    throw const FormatException('仅支持 PNG、JPEG 或 WebP 位图头像');
  }

  final buffer = await ui.ImmutableBuffer.fromUint8List(source);
  ui.ImageDescriptor? descriptor;
  ui.Codec? codec;
  ui.Image? decoded;
  try {
    descriptor = await ui.ImageDescriptor.encoded(buffer);
    final width = descriptor.width;
    final height = descriptor.height;
    if (width <= 0 ||
        height <= 0 ||
        width > _kAvatarMaxSourceDimension ||
        height > _kAvatarMaxSourceDimension ||
        width * height > _kAvatarMaxSourcePixels) {
      throw const FormatException('头像图片尺寸过大');
    }
    final longest = math.max(width, height);
    final scaled = math.min(longest, 512);
    codec = await descriptor.instantiateCodec(
      targetWidth: width >= height ? scaled : null,
      targetHeight: height > width ? scaled : null,
    );
    final frame = await codec.getNextFrame();
    decoded = frame.image;
  } on FormatException {
    rethrow;
  } on Object {
    throw const FormatException('无法解析头像图片');
  } finally {
    codec?.dispose();
    descriptor?.dispose();
    buffer.dispose();
  }

  final image = decoded;
  try {
    for (final edge in _kAvatarOutputEdges) {
      final square = await _renderSquarePng(image, edge);
      if (square.length <= kAvatarMaxInlineBytes) {
        return square;
      }
    }
  } finally {
    image.dispose();
  }
  throw const FormatException('头像压缩后仍超过 28KB，请选择更简单的图片');
}

Future<Uint8List> _renderSquarePng(ui.Image source, int edge) async {
  final recorder = ui.PictureRecorder();
  final canvas = ui.Canvas(recorder);
  final side = math.min(source.width, source.height).toDouble();
  final src = ui.Rect.fromLTWH(
    (source.width - side) / 2,
    (source.height - side) / 2,
    side,
    side,
  );
  final dst = ui.Rect.fromLTWH(0, 0, edge.toDouble(), edge.toDouble());
  canvas.drawImageRect(
    source,
    src,
    dst,
    ui.Paint()
      ..isAntiAlias = true
      ..filterQuality = ui.FilterQuality.high,
  );
  final picture = recorder.endRecording();
  ui.Image? output;
  try {
    output = await picture.toImage(edge, edge);
    final data = await output.toByteData(format: ui.ImageByteFormat.png);
    if (data == null) {
      throw const FormatException('头像编码失败');
    }
    return data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes);
  } finally {
    output?.dispose();
    picture.dispose();
  }
}
