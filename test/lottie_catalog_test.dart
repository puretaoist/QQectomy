import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/api/echo_models.dart';
import 'package:qqectomy/api/lottie_catalog.dart';

void main() {
  test('内置 16 个 Noto Lottie .tgs 资产完整且可合法解压为 Lottie JSON', () {
    expect(kBuiltinLottieEmojis.length, 16);
    for (final emoji in kBuiltinLottieEmojis) {
      final file = File(emoji.assetPath);
      expect(file.existsSync(), isTrue, reason: 'missing ${emoji.assetPath}');
      final raw = file.readAsBytesSync();
      expect(raw[0], 0x1F);
      expect(raw[1], 0x8B);
      final decoded = decodeLottieGzipBytes(raw);
      final jsonObj = jsonDecode(utf8.decode(decoded)) as Map<String, dynamic>;
      expect(jsonObj['layers'], isA<List<dynamic>>());
      expect((jsonObj['layers'] as List<dynamic>).isNotEmpty, isTrue);
      expect(parseBuiltinLottieBody(emoji.wireBody)?.id, emoji.id);
      expect(stickerPreviewText(emoji.wireBody, null), '[动态表情]');
    }
  });

  test('isStickerFileName 兼容 .png/.jpg/.webp/.gif/.tgs 并拒绝非法名', () {
    final sha = 'a' * 64;
    for (final ext in <String>['png', 'jpg', 'jpeg', 'webp', 'gif', 'tgs']) {
      expect(isStickerFileName('sticker_$sha.$ext'), isTrue);
    }
    expect(isStickerFileName('sticker_$sha.exe'), isFalse);
    expect(isStickerFileName('sticker_short.tgs'), isFalse);
    expect(stickerFileExtension('application/x-tgsticker'), 'tgs');
  });
}
