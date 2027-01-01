import 'echo_models.dart';

({int start, String query})? mentionQuery(String text, int cursor) {
  if (cursor <= 0 || cursor > text.length) return null;
  final prefix = text.substring(0, cursor);
  final start = prefix.lastIndexOf('@');
  if (start < 0) return null;
  if (start > 0 &&
      prefix.substring(0, start).toLowerCase() != '/ask' &&
      RegExp(r'[a-zA-Z0-9._%+/@-]').hasMatch(prefix[start - 1])) {
    return null;
  }
  final query = prefix.substring(start + 1);
  if (query.length > 64 || query.contains(RegExp(r'[\s，,:：、。！？!?；;]'))) {
    return null;
  }
  return (start: start, query: query);
}

typedef MentionTarget = ({
  String key,
  String name,
  String address,
  EchoContact? contact,
});

// 备注只在本机展示和搜索。公开名缺失或重名时使用完整公钥，避免误点名。
Iterable<MentionTarget> mentionTargets(
  Map<String, EchoContact?> members,
  String query,
) sync* {
  final names = <String, String>{};
  final counts = <String, int>{};
  for (final entry in members.entries) {
    final contact = entry.value;
    final public = contact?.publicName.trim() ?? '';
    final name = public.isNotEmpty
        ? public
        : contact != null && contact.localAlias.trim().isEmpty
        ? contact.name.trim()
        : '';
    names[entry.key] = name;
    counts.update(name.toLowerCase(), (n) => n + 1, ifAbsent: () => 1);
  }
  final needle = query.toLowerCase();
  for (final entry in members.entries) {
    final member = entry.key;
    final contact = entry.value;
    final label = contact?.name.trim() ?? '';
    final public = names[member]!;
    final lower = public.toLowerCase();
    if (!label.toLowerCase().contains(needle) &&
        !lower.contains(needle) &&
        !member.toLowerCase().contains(needle)) {
      continue;
    }
    final useKey =
        public.isEmpty ||
        counts[lower] != 1 ||
        const {'我', '所有人', 'all'}.contains(lower) ||
        public.contains('@') ||
        public.contains(RegExp(r'[{}|\r\n]')) ||
        public.runes.length > 64 ||
        public.endsWith('…');
    final short = member.length > 10 ? '${member.substring(0, 8)}…' : member;
    yield (
      key: member,
      name: label.isEmpty ? short : label,
      address: useKey ? member : public,
      contact: contact,
    );
  }
}
