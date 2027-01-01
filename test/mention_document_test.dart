import 'package:flutter_test/flutter_test.dart';
import 'package:qqectomy/api/mention_document.dart';

void main() {
  final alice = 'ab' * 32;
  final bob = 'cd' * 32;

  test('同名成员在草稿恢复、前插表情和删除后仍绑定各自公钥', () {
    final doc = MentionDocument();
    final wire = '@{$alice|同名} @{$bob|同名} 你好';
    expect(doc.restore(wire), '@同名 @同名 你好');
    doc.update('😀 @同名 @同名 你好');
    expect(doc.encode(), '😀 $wire');
    doc.update('😀 @改名 @同名 你好');
    expect(doc.encode(), '😀 @改名 @{$bob|同名} 你好');
    doc.update('');
    expect(doc.encode(), isEmpty);
  });

  test('纯文本不会按昵称自动绑定，候选只绑定选中的区间', () {
    final doc = MentionDocument()..update('@Ab @Ab ');
    doc.bind(4, 7, bob);
    expect(doc.encode(), '@Ab @{$bob|Ab} ');
    expect(MentionDocument.display(doc.encode()), '@Ab @Ab ');
    expect(MentionDocument.display('@{all|所有人}'), '@所有人');
  });
}
