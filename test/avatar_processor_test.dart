import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/avatar_processor.dart';

const String _onePixelPng =
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('normalizeAvatarFile 重编码为受限方形 PNG', () async {
    final dir = await Directory.systemTemp.createTemp('qqectomy_avatar_');
    addTearDown(() => dir.delete(recursive: true));
    final file = File('${dir.path}${Platform.pathSeparator}avatar.png');
    await file.writeAsBytes(base64Decode(_onePixelPng));

    final bytes = await normalizeAvatarFile(file.path);
    expect(bytes.length, lessThanOrEqualTo(kAvatarMaxInlineBytes));
    expect(bytes.sublist(0, 8), <int>[137, 80, 78, 71, 13, 10, 26, 10]);
    final width = ByteData.sublistView(bytes, 16, 20).getUint32(0);
    final height = ByteData.sublistView(bytes, 20, 24).getUint32(0);
    expect(width, height);
    expect(width, lessThanOrEqualTo(256));
    expect(width, greaterThan(0));
  });

  test('normalizeAvatarFile 拒绝非位图', () async {
    final dir = await Directory.systemTemp.createTemp('qqectomy_avatar_');
    addTearDown(() => dir.delete(recursive: true));
    final file = File('${dir.path}${Platform.pathSeparator}avatar.gif');
    await file.writeAsBytes(utf8.encode('GIF89a-not-supported'));

    await expectLater(
      normalizeAvatarFile(file.path),
      throwsA(isA<FormatException>()),
    );
  });
}
