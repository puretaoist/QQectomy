import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/echo_controller.dart';
import 'package:qqectomy/api/echo_models.dart';
import 'package:qqectomy/api/lottie_catalog.dart';

void main() {
  test('保留历史 ID，所有基础表情分类完整且不含肤色变体', () {
    final ids = kBuiltinLottieEmojis.map((entry) => entry.id).toList();
    expect(
      ids.take(16),
      'grinning joy rofl blush heart_eyes thinking sunglasses '
              'cry rage astonished pleading thumbs_up clap heart fire party'
          .split(' '),
    );
    expect(ids.length, 611);
    expect(ids.toSet(), hasLength(ids.length));
    expect(ids.any(RegExp(r'1f3f[b-f]').hasMatch), isFalse);
    expect(kBuiltinLottieGroups['全部'], same(kBuiltinLottieEmojis));
    final grouped = kBuiltinLottieGroups.entries
        .where((group) => group.key != '全部')
        .expand((group) => group.value);
    expect(grouped, unorderedEquals(kBuiltinLottieEmojis));
    final disk = Directory('assets/lottie')
        .listSync()
        .whereType<File>()
        .where((file) => file.path.endsWith('.tgs'))
        .map((file) => file.uri.pathSegments.last);
    expect(disk, unorderedEquals(ids.map((id) => '$id.tgs')));
    expect(parseBuiltinLottieBody('${kBuiltinLottiePrefix}unknown'), isNull);
  });

  test('内置 Noto 动效均可解压为 Lottie JSON 且消息 ID 往返一致', () {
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
