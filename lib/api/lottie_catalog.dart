/// 内置 Lottie 动态表情目录与 Gzip `.tgs` 内存解压缓存。
/// 内置表情发送时仅传输轻量资源 ID（无需重复传输动画本体）；
/// 自定义 `.tgs` 动效走统一 SHA-256 媒体缓存与乐观引用。
library;

import 'dart:collection';
import 'dart:io';

import 'package:flutter/services.dart';

const String kBuiltinLottiePrefix = '\x1eQQECTOMY_LOTTIE_V1:';

class BuiltinLottieEmoji {
  const BuiltinLottieEmoji({
    required this.id,
    required this.label,
    this.category = '笑脸',
  });

  final String id;
  final String label;
  final String category;

  String get assetPath => 'assets/lottie/$id.tgs';
  String get wireBody => '$kBuiltinLottiePrefix$id';
}

// Google Noto Animated Emoji（CC BY 4.0）。保留首批表情的历史 ID 和顺序。
const _original = <BuiltinLottieEmoji>[
  BuiltinLottieEmoji(id: 'grinning', label: '开心'),
  BuiltinLottieEmoji(id: 'joy', label: '笑哭'),
  BuiltinLottieEmoji(id: 'rofl', label: '笑翻'),
  BuiltinLottieEmoji(id: 'blush', label: '微笑'),
  BuiltinLottieEmoji(id: 'heart_eyes', label: '心动'),
  BuiltinLottieEmoji(id: 'thinking', label: '思考'),
  BuiltinLottieEmoji(id: 'sunglasses', label: '酷'),
  BuiltinLottieEmoji(id: 'cry', label: '大哭'),
  BuiltinLottieEmoji(id: 'rage', label: '生气'),
  BuiltinLottieEmoji(id: 'astonished', label: '惊讶'),
  BuiltinLottieEmoji(id: 'pleading', label: '委屈'),
  BuiltinLottieEmoji(id: 'thumbs_up', label: '点赞', category: '手势'),
  BuiltinLottieEmoji(id: 'clap', label: '鼓掌', category: '手势'),
  BuiltinLottieEmoji(id: 'heart', label: '爱心', category: '情感'),
  BuiltinLottieEmoji(id: 'fire', label: '火热', category: '情感'),
  BuiltinLottieEmoji(id: 'party', label: '庆祝', category: '情感'),
];

// 新表情以 Unicode 码点序列作为资源 ID，保留变体选择符与零宽连接符。
const _noto = <String, String>{
  '笑脸':
      '😃 😄 😁 😆 😅 😉 😗 😙 😚 😘 🥰 🤩 🥳 🫠 🙃 🙂 '
      '🥲 🥹 ☺️ 😌 🙂‍↕️ 🙂‍↔️ 😏 🤤 😋 😛 😝 😜 🤪 🫪 😔 😬 '
      '😑 😐 😶 😶‍🌫️ 🫥 🤐 🫡 🤫 🫢 🤭 🥱 🤗 🫣 😱 🤨 🧐 '
      '😒 🙄 😮‍💨 😤 😠 🤬 😞 😓 😟 😥 😢 ☹️ 🙁 🫤 😕 😰 '
      '😨 😧 😦 😮 😯 😳 🤯 😖 😣 😩 😫 😵 😵‍💫 🫨 🥴 🥵 '
      '🥶 🤢 🤮 🫩 😴 😪 🤧 🤒 🤕 😷 🤥 😇 🤠 🤑 🤓 🥸 '
      '🤡 💩 😈 👿 👻 💀 🤖 👹 ☃️ ⛄ 👽 👾 🌚 🌝 🌞 🌛 '
      '🌜 😺 😸 😹 😻 😼 😽 🙀 😿 😾 🙈 🙉 🙊',
  '情感':
      '⭐ 🌟 ✨ ⚡ 💥 🫯 🕳️ 💯 🎊 🧡 💛 💚 🩵 💙 💜 🤎 '
      '🖤 🩶 🤍 🩷 💘 💝 💖 💗 💓 💞 💕 💌 💟 ♥️ ❣️ ❤️‍🩹 '
      '💔 ❤️‍🔥 💋',
  '手势':
      '🫂 🗣️ 👣 🫆 🧠 🫀 🩸 🦠 🦴 👀 👁️ 🫦 👃 👂 🦻 🦶 '
      '🦵 🦿 🦾 💪 👎 🫶 🙌 👐 🤲 🤜 🤛 ✊ 👊 🫳 🫴 🫱 '
      '🫲 🫸 🫷 👋 🤚 🖐️ ✋ 🖖 🤟 🤘 ✌️ 🤞 🫰 🤙 🤌 🤏 '
      '👌 🫵 👉 👈 ☝️ 👆 👇 🖕 ✍️ 🤳 🙏 💅 🤝 🪂 🫈 💃',
  '自然':
      '💐 🌹 🥀 🌷 🪷 🌸 🪻 🌼 🍂 🍁 🍄 🌿 🌱 🍃 🍀 🌵 '
      '🪾 🌲 🪨 🛘 🌋 🏞️ 🌅 🌄 🌊 🌬️ ❄️ 🌀 🌪️ 🌈 💧 ☁️ '
      '🌧️ 🌩️ ⛅ 🪐 🌍 🌎 🌏 🌌 ☄️',
  '动物':
      '🦁 🐺 🐻 🐼 🦊 🐮 🦄 🦎 🐉 🦖 🦕 🐢 🐊 🐍 🐸 🐇 '
      '🐀 🐩 🐕 🦮 🐕‍🦺 🐖 🐎 🫏 🐂 🐐 🦥 🦘 🐅 🐒 🦍 🦧 '
      '🐿️ 🦝 🦔 🦦 🦇 🐦 🐦‍⬛ 🐓 🐣 🐤 🐥 🦅 🦉 🕊️ 🪿 🦩 '
      '🦚 🐦‍🔥 🐧 🦭 🦈 🫍 🐬 🐳 🐟 🐡 🦞 🦀 🐙 🪼 🫧 🦂 '
      '🕷️ 🐌 🐜 🦗 🦟 🪳 🪰 🐝 🐞 🦋 🐛 🪱 🐾',
  '美食':
      '🍓 🍒 🍎 🍅 🍉 🍊 🥕 🥭 🍍 🌽 🍋 🍈 🍐 🫛 🥬 🫑 '
      '🥝 🥑 🥦 🥒 🫐 🍇 🫜 🥔 🧅 🫚 🧄 🫘 🍞 🥞 🍳 🧀 '
      '🥓 🍗 🍔 🌭 🥨 🍕 🌮 🌯 🍝 🥗 🍜 🍢 🍡 🍨 🍦 🥧 '
      '🍩 🍪 🧂 🍿 🧋 🧃 🍼 🍵 ☕ 🫖 🧉 🍻 🥂 🍾 🍷 🫗 '
      '🍹 🥢 🍽️',
  '旅行':
      '🛑 🚧 🚨 ⛽ 🛟 ⚓ 🚦 🚲 🏍️ 🚗 🚚 🚜 🏎️ 🚕 🚌 🚂 '
      '⛵ 🛶 🛸 🚀 ✈️ 🛫 🛬 🎢 🎡 🎠 🗿 🏚️ 🏠 🏕️ 🌇',
  '活动':
      '🎈 🎂 🎁 🎆 🪔 🪅 🪩 🥇 🥈 🥉 🏆 ⚽ ⚾ 🥎 🏀 🏉 '
      '🎾 🏸 🥍 🏏 🏑 🏒 🎿 ⛸️ 🛼 🩰 🛹 ⛳ 🎯 🥏 🪃 🪁 '
      '🎣 🥋 🎱 🏓 🎳 ♟️ 🎲 🎰 🪄 📷 📸 🫟 🎷 🎺 🪊 🎸 '
      '🪕 🎻 🪉 🥁 🪇 📺 🎞️ 🎬 🎭 🎟️',
  '物品':
      '📟 🔌 🔋 🪫 💿 💻 🖨️ 🪎 🪙 💎 💸 ⚖️ 🛒 💡 🧹 🧦 '
      '🎓 👑 💍 🪭 ☂️ 👠 👟 🌡️ 🩺 🛠️ 🪏 ⚙️ ⛓️‍💥 ⛓️ 🖇️ ✂️ '
      '✏️ 📚 📊 📈 📉 🗑️ 📦 🗳️ ⏰ ⌛ ⏳ 🛎️ 🔔 📣 🔎 🔮 '
      '💣 🪤 🔒',
  '符号':
      '♠️ ♈ ♉ ♊ ♋ ♌ ♍ ♎ ♏ ♐ ♑ ♒ ♓ ⛎ 🗯️ 💬 '
      '❗ ❓ ⁉️ ‼️ ❌ 🆘 ♨️ 📴 ☢️ ☣️ ⚠️ ✅ 🆕 🆓 🆙 🆗 '
      '🆒 🚮 ☮️ ☯️ ♾️ 🎶 ➕ ©️ ®️ ™️ 🏁 🚩 🏴 🏳️',
};

final List<BuiltinLottieEmoji> kBuiltinLottieEmojis = List.unmodifiable([
  ..._original,
  for (final group in _noto.entries)
    for (final glyph in group.value.split(' '))
      BuiltinLottieEmoji(
        id: 'u${glyph.runes.map((r) => r.toRadixString(16)).join('_')}',
        label: glyph,
        category: group.key,
      ),
]);

final Map<String, List<BuiltinLottieEmoji>> kBuiltinLottieGroups = {
  '全部': kBuiltinLottieEmojis,
  for (final category in _noto.keys)
    category: List.unmodifiable(
      kBuiltinLottieEmojis.where((e) => e.category == category),
    ),
};

final Map<String, BuiltinLottieEmoji> _kBuiltinById =
    <String, BuiltinLottieEmoji>{
      for (final item in kBuiltinLottieEmojis) item.id: item,
    };

BuiltinLottieEmoji? parseBuiltinLottieBody(String? body) {
  if (body == null || !body.startsWith(kBuiltinLottiePrefix)) {
    return null;
  }
  final id = body.substring(kBuiltinLottiePrefix.length).trim();
  return _kBuiltinById[id];
}

bool isLottieFileName(String? name) =>
    name != null && name.toLowerCase().endsWith('.tgs');

bool _isGzipBytes(Uint8List raw) =>
    raw.length >= 2 && raw[0] == 0x1F && raw[1] == 0x8B;

/// 限制解压后 JSON 不超过 2 MiB，与 Rust 端防 Gzip 炸弹上限一致。
const int _kMaxLottieJsonBytes = 2 * 1024 * 1024;
const int _kDecodedCacheCap = 48;
final LinkedHashMap<String, Uint8List> _decodedCache =
    LinkedHashMap<String, Uint8List>();

Uint8List? _cacheGet(String key) {
  final hit = _decodedCache.remove(key);
  if (hit != null) {
    _decodedCache[key] = hit;
  }
  return hit;
}

void _cachePut(String key, Uint8List value) {
  _decodedCache.remove(key);
  if (_decodedCache.length >= _kDecodedCacheCap) {
    _decodedCache.remove(_decodedCache.keys.first);
  }
  _decodedCache[key] = value;
}

Uint8List decodeLottieGzipBytes(Uint8List raw) {
  final decoded = _isGzipBytes(raw)
      ? Uint8List.fromList(gzip.decode(raw))
      : raw;
  if (decoded.isEmpty || decoded.length > _kMaxLottieJsonBytes) {
    throw const FormatException('Lottie 动效解压体积无效或超限');
  }
  return decoded;
}

Future<Uint8List> loadLottieJsonFromAsset(String assetPath) async {
  final key = 'asset:$assetPath';
  final cached = _cacheGet(key);
  if (cached != null) return cached;
  final data = await rootBundle.load(assetPath);
  final raw = data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes);
  final jsonBytes = decodeLottieGzipBytes(raw);
  _cachePut(key, jsonBytes);
  return jsonBytes;
}

Future<Uint8List> loadLottieJsonFromFile(String filePath) async {
  final key = 'file:$filePath';
  final cached = _cacheGet(key);
  if (cached != null) return cached;
  final raw = await File(filePath).readAsBytes();
  final jsonBytes = decodeLottieGzipBytes(raw);
  _cachePut(key, jsonBytes);
  return jsonBytes;
}
