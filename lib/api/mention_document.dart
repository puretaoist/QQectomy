typedef MentionRange = ({int start, int end, String key});

class MentionDocument {
  static final _pattern = RegExp(
    r'@\{([0-9a-f]{64}|all)\|([^@{}|\r\n]{1,64})\}',
    unicode: true,
  );
  String _text = '';
  final _ranges = <MentionRange>[];

  static String display(String source) =>
      source.replaceAllMapped(_pattern, (m) => '@${m[2]}');

  String restore(String source) {
    _ranges.clear();
    var removed = 0;
    _text = source.replaceAllMapped(_pattern, (m) {
      final start = m.start - removed;
      final label = '@${m[2]}';
      _ranges.add((start: start, end: start + label.length, key: m[1]!));
      removed += m.end - m.start - label.length;
      return label;
    });
    return _text;
  }

  void bind(int start, int end, String key) {
    _ranges.removeWhere((r) => r.start < end && r.end > start);
    _ranges.add((start: start, end: end, key: key));
    _ranges.sort((a, b) => a.start.compareTo(b.start));
  }

  // 按 UTF-16 编辑区间移动实体。昵称内部被改动时解除绑定，绝不按同名重新匹配。
  void update(String next) {
    final old = _text;
    if (next == old) return;
    _text = next;
    if (_ranges.isEmpty) return;
    var left = 0;
    var right = old.length;
    final delta = next.length - old.length;
    while (left < old.length && left < next.length && old[left] == next[left]) {
      left++;
    }
    while (right > left &&
        right + delta > left &&
        old[right - 1] == next[right + delta - 1]) {
      right--;
    }
    for (var i = _ranges.length - 1; i >= 0; i--) {
      final r = _ranges[i];
      if (r.end <= left) continue;
      if (r.start >= right) {
        _ranges[i] = (start: r.start + delta, end: r.end + delta, key: r.key);
      } else {
        _ranges.removeAt(i);
      }
    }
  }

  String encode() {
    var result = _text;
    for (final r in _ranges.reversed) {
      final label = _text.substring(r.start + 1, r.end);
      result = result.replaceRange(r.start, r.end, '@{${r.key}|$label}');
    }
    return result;
  }
}
