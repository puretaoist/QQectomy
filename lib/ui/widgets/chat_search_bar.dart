/// Telegram Android `ChatActivity` 风格聊天内搜索组件：
/// - `buildHighlightSpans`：多关键词大小写无关高亮片段（聊天冒泡与全局搜索共用）
/// - `TgChatSearchBottomBar`：对齐 `ChatActivity.java` `searchContainer`（44dp 底部搜索条：
///   `1 / N` 计数、`列表 / 聊天` 视图切换、`↑ / ↓` 跨历史上下跳转）
/// - `TgChatSearchResultList`：对齐 `SearchAsList` 全历史命中列表，点击直接回聊天流定位高亮
library;

import 'package:flutter/material.dart';

import '../../api/echo_models.dart';
import '../theme/telegram_theme.dart';
import 'glass_surface.dart';
import 'telegram_avatar.dart';

/// 将搜索词按空白拆分为最多 6 个小写关键词。
List<String> splitSearchTokens(String query) {
  final out = <String>[];
  for (final raw in query.trim().split(RegExp(r'\s+'))) {
    final t = raw.trim().toLowerCase();
    if (t.isNotEmpty && !out.contains(t)) {
      out.add(t);
      if (out.length >= 6) break;
    }
  }
  return out;
}

/// 生成多关键词高亮 `InlineSpan` 列表（合并重叠区间，兼容中文与英文大小写无关匹配）。
List<InlineSpan> buildHighlightSpans({
  required String text,
  required String query,
  required TextStyle baseStyle,
  required Color highlightBg,
  required Color highlightFg,
}) {
  final tokens = splitSearchTokens(query);
  if (text.isEmpty || tokens.isEmpty) {
    return <InlineSpan>[TextSpan(text: text, style: baseStyle)];
  }
  final lower = text.toLowerCase();
  final ranges = <(int, int)>[];
  for (final tok in tokens) {
    var start = 0;
    while (true) {
      final idx = lower.indexOf(tok, start);
      if (idx < 0) break;
      final end = idx + tok.length;
      if (end <= text.length) {
        ranges.add((idx, end));
      }
      start = end;
    }
  }
  if (ranges.isEmpty) {
    return <InlineSpan>[TextSpan(text: text, style: baseStyle)];
  }
  ranges.sort((a, b) => a.$1 != b.$1 ? a.$1.compareTo(b.$1) : a.$2.compareTo(b.$2));
  final merged = <(int, int)>[];
  for (final r in ranges) {
    if (merged.isEmpty || r.$1 > merged.last.$2) {
      merged.add(r);
    } else if (r.$2 > merged.last.$2) {
      merged[merged.length - 1] = (merged.last.$1, r.$2);
    }
  }
  final spans = <InlineSpan>[];
  var cursor = 0;
  final hlStyle = baseStyle.copyWith(
    backgroundColor: highlightBg,
    color: highlightFg,
    fontWeight: FontWeight.w600,
  );
  for (final r in merged) {
    if (r.$1 > cursor) {
      spans.add(TextSpan(text: text.substring(cursor, r.$1), style: baseStyle));
    }
    spans.add(TextSpan(text: text.substring(r.$1, r.$2), style: hlStyle));
    cursor = r.$2;
  }
  if (cursor < text.length) {
    spans.add(TextSpan(text: text.substring(cursor), style: baseStyle));
  }
  return spans;
}

/// 格式化搜索结果简洁时间戳。
String formatSearchTimestamp(int unixSecs) {
  if (unixSecs <= 0) return '';
  final dt = DateTime.fromMillisecondsSinceEpoch(unixSecs * 1000);
  final now = DateTime.now();
  String two(int n) => n.toString().padLeft(2, '0');
  if (dt.year == now.year && dt.month == now.month && dt.day == now.day) {
    return '${two(dt.hour)}:${two(dt.minute)}';
  }
  if (dt.year == now.year) {
    return '${dt.month}/${dt.day}';
  }
  return '${dt.year}/${dt.month}/${dt.day}';
}

/// 对齐 Telegram Android `ChatActivity.searchContainer`（高 44dp）的悬浮毛玻璃底栏。
class TgChatSearchBottomBar extends StatelessWidget {
  const TgChatSearchBottomBar({
    super.key,
    required this.query,
    required this.loading,
    required this.totalHits,
    required this.currentIndex,
    required this.listMode,
    required this.onPrevOlder,
    required this.onNextNewer,
    required this.onToggleListMode,
  });

  final String query;
  final bool loading;
  final int totalHits;
  final int currentIndex;
  final bool listMode;
  final VoidCallback? onPrevOlder;
  final VoidCallback? onNextNewer;
  final VoidCallback? onToggleListMode;

  @override
  Widget build(BuildContext context) {
    final bottomInset = MediaQuery.viewPaddingOf(context).bottom;
    final hasQuery = query.trim().isNotEmpty;
    final hasHits = totalHits > 0;
    final countText = !hasQuery
        ? '输入关键词搜索全量记录'
        : loading
            ? '搜索中…'
            : !hasHits
                ? '无结果'
                : listMode
                    ? '共 $totalHits 条匹配'
                    : '${currentIndex + 1} / $totalHits';

    return Padding(
      padding: EdgeInsets.fromLTRB(10, 0, 10, 8 + bottomInset),
      child: GlassSurface.capsule(
        radius: 22,
        padding: const EdgeInsets.symmetric(horizontal: 12),
        child: SizedBox(
          height: 44,
          child: Row(
            children: <Widget>[
              Expanded(
                child: AnimatedSwitcher(
                  duration: const Duration(milliseconds: 160),
                  layoutBuilder: (cur, prev) => Stack(
                    alignment: Alignment.centerLeft,
                    children: <Widget>[...prev, ?cur],
                  ),
                  child: Text(
                    countText,
                    key: ValueKey<String>(countText),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 14.5,
                      fontWeight: hasHits ? FontWeight.w600 : FontWeight.w400,
                      color: hasQuery && !hasHits && !loading
                          ? TelegramColors.textMuted
                          : TelegramColors.textPrimary,
                    ),
                  ),
                ),
              ),
              TextButton(
                onPressed: hasHits ? onToggleListMode : null,
                style: TextButton.styleFrom(
                  foregroundColor: TelegramColors.accent,
                  disabledForegroundColor:
                      TelegramColors.textMuted.withValues(alpha: 0.45),
                  padding: const EdgeInsets.symmetric(horizontal: 10),
                  minimumSize: const Size(0, 36),
                  tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                ),
                child: Text(
                  listMode ? '聊天视图' : '列表视图',
                  style: const TextStyle(
                    fontSize: 14,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              if (!listMode) ...<Widget>[
                const SizedBox(width: 2),
                IconButton(
                  tooltip: '上一条（更早）',
                  onPressed: onPrevOlder,
                  iconSize: 22,
                  padding: EdgeInsets.zero,
                  constraints: const BoxConstraints.tightFor(
                    width: 36,
                    height: 36,
                  ),
                  color: TelegramColors.textPrimary,
                  disabledColor:
                      TelegramColors.textMuted.withValues(alpha: 0.35),
                  icon: const Icon(Icons.keyboard_arrow_up_rounded),
                ),
                IconButton(
                  tooltip: '下一条（更新）',
                  onPressed: onNextNewer,
                  iconSize: 22,
                  padding: EdgeInsets.zero,
                  constraints: const BoxConstraints.tightFor(
                    width: 36,
                    height: 36,
                  ),
                  color: TelegramColors.textPrimary,
                  disabledColor:
                      TelegramColors.textMuted.withValues(alpha: 0.35),
                  icon: const Icon(Icons.keyboard_arrow_down_rounded),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

/// 对齐 Telegram `SearchAsList`：聊天内全历史命中结果列表，点击直达对应消息。
class TgChatSearchResultList extends StatelessWidget {
  const TgChatSearchResultList({
    super.key,
    required this.hits,
    required this.query,
    required this.topPadding,
    required this.bottomPadding,
    required this.avatarCorners,
    required this.avatarPathForSender,
    required this.onSelectHit,
  });

  final List<EchoMessage> hits;
  final String query;
  final double topPadding;
  final double bottomPadding;
  final double avatarCorners;
  final String? Function(String senderId) avatarPathForSender;
  final ValueChanged<int> onSelectHit;

  @override
  Widget build(BuildContext context) {
    final hlBg = TelegramColors.accent.withValues(
      alpha: TelegramColors.isDark ? 0.34 : 0.22,
    );
    final hlFg = TelegramColors.textPrimary;

    return ColoredBox(
      color: TelegramColors.bgApp,
      child: ListView.separated(
        padding: EdgeInsets.only(top: topPadding, bottom: bottomPadding),
        itemCount: hits.length,
        separatorBuilder: (_, _) => Container(
          height: 0.6,
          margin: const EdgeInsets.only(left: 72),
          color: TelegramColors.divider,
        ),
        itemBuilder: (ctx, i) {
          final m = hits[i];
          final preview = m.body.isNotEmpty
              ? m.body
              : (m.attachmentName != null ? '[附件] ${m.attachmentName}' : '');
          final snippet =
              m.attachmentName != null && m.body.isNotEmpty
                  ? '${m.body} · ${m.attachmentName}'
                  : preview;
          return InkWell(
            onTap: () => onSelectHit(i),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  TelegramAvatar(
                    name: m.senderName,
                    size: 44,
                    corners: avatarCorners,
                    imagePath: avatarPathForSender(m.senderId),
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Row(
                          children: <Widget>[
                            Expanded(
                              child: Text(
                                m.senderName,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  fontSize: 15,
                                  fontWeight: FontWeight.w600,
                                  color: TelegramColors.textPrimary,
                                ),
                              ),
                            ),
                            const SizedBox(width: 8),
                            Text(
                              formatSearchTimestamp(m.createdAt),
                              style: TextStyle(
                                fontSize: 12,
                                color: TelegramColors.textMuted,
                              ),
                            ),
                          ],
                        ),
                        const SizedBox(height: 3),
                        Text.rich(
                          TextSpan(
                            children: buildHighlightSpans(
                              text: snippet,
                              query: query,
                              baseStyle: TextStyle(
                                fontSize: 14,
                                height: 1.3,
                                color: TelegramColors.textSecondary,
                              ),
                              highlightBg: hlBg,
                              highlightFg: hlFg,
                            ),
                          ),
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          );
        },
      ),
    );
  }
}
