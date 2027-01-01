/// Telegram 风格轻量富文本与 Markdown 消息渲染器（零外部依赖）：
/// - 支持围栏代码块（带语言标签与一键复制按钮）、行内代码、**粗体**、*斜体*、~~删除线~~
/// - 支持 `@提及` 高亮与可点击 `http(s)://` 链接
library;

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../theme/telegram_theme.dart';
import 'media_viewers.dart';

/// 快速判断消息正文是否包含 Markdown、代码块、URL 或 `@提及`，纯文本可走轻量快速路径。
bool hasRichFormatting(String text) {
  if (text.isEmpty) return false;
  return text.contains('```') ||
      text.contains('`') ||
      text.contains('**') ||
      text.contains('~~') ||
      text.contains('http://') ||
      text.contains('https://') ||
      text.contains('@') ||
      _italicProbe.hasMatch(text);
}

final RegExp _italicProbe = RegExp(r'(?<!\*)\*[^*\n]+\*(?!\*)');

class RichMessageText extends StatefulWidget {
  const RichMessageText({
    super.key,
    required this.text,
    required this.style,
    required this.linkColor,
    required this.outgoing,
  });

  final String text;
  final TextStyle style;
  final Color linkColor;
  final bool outgoing;

  @override
  State<RichMessageText> createState() => _RichMessageTextState();
}

class _RichMessageTextState extends State<RichMessageText> {
  final List<TapGestureRecognizer> _recognizers = <TapGestureRecognizer>[];

  static final RegExp _fenceRegex = RegExp(
    r'```([a-zA-Z0-9_+#.-]*)\r?\n([\s\S]*?)```',
  );
  static final RegExp _inlineRegex = RegExp(
    r'(`[^`\n]+`)'
    r'|(\*\*[^*\n]+\*\*)'
    r'|(~~[^~\n]+~~)'
    r'|((?<!\*)\*[^*\n]+\*(?!\*))'
    r'|(https?://[^\s<>]+)'
    r'|((?:^|(?<=\s))@[\u4e00-\u9fa5A-Za-z0-9_.-]{1,32})',
  );

  void _clearRecognizers() {
    for (final r in _recognizers) {
      r.dispose();
    }
    _recognizers.clear();
  }

  @override
  void dispose() {
    _clearRecognizers();
    super.dispose();
  }

  List<InlineSpan> _parseInline(String raw) {
    final spans = <InlineSpan>[];
    var cursor = 0;
    final codeBg = widget.outgoing
        ? Colors.black.withValues(alpha: TelegramColors.isDark ? 0.24 : 0.08)
        : Colors.black.withValues(alpha: TelegramColors.isDark ? 0.28 : 0.06);
    for (final m in _inlineRegex.allMatches(raw)) {
      if (m.start > cursor) {
        spans.add(TextSpan(text: raw.substring(cursor, m.start)));
      }
      final gCode = m.group(1);
      final gBold = m.group(2);
      final gStrike = m.group(3);
      final gItalic = m.group(4);
      final gUrl = m.group(5);
      final gMention = m.group(6);

      if (gCode != null) {
        spans.add(
          TextSpan(
            text: gCode.substring(1, gCode.length - 1),
            style: widget.style.copyWith(
              fontFamily: 'monospace',
              fontSize: (widget.style.fontSize ?? 15.5) - 1.2,
              backgroundColor: codeBg,
            ),
          ),
        );
      } else if (gBold != null) {
        spans.add(
          TextSpan(
            text: gBold.substring(2, gBold.length - 2),
            style: const TextStyle(fontWeight: FontWeight.w700),
          ),
        );
      } else if (gStrike != null) {
        spans.add(
          TextSpan(
            text: gStrike.substring(2, gStrike.length - 2),
            style: const TextStyle(decoration: TextDecoration.lineThrough),
          ),
        );
      } else if (gItalic != null) {
        spans.add(
          TextSpan(
            text: gItalic.substring(1, gItalic.length - 1),
            style: const TextStyle(fontStyle: FontStyle.italic),
          ),
        );
      } else if (gUrl != null) {
        final rec = TapGestureRecognizer()
          ..onTap = () => openExternalUrl(context, gUrl);
        _recognizers.add(rec);
        spans.add(
          TextSpan(
            text: gUrl,
            style: TextStyle(
              color: widget.linkColor,
              decoration: TextDecoration.underline,
            ),
            recognizer: rec,
          ),
        );
      } else if (gMention != null) {
        spans.add(
          TextSpan(
            text: gMention,
            style: TextStyle(
              color: widget.linkColor,
              fontWeight: FontWeight.w600,
            ),
          ),
        );
      }
      cursor = m.end;
    }
    if (cursor < raw.length) {
      spans.add(TextSpan(text: raw.substring(cursor)));
    }
    return spans;
  }

  @override
  Widget build(BuildContext context) {
    _clearRecognizers();
    final text = widget.text;
    final fences = _fenceRegex.allMatches(text).toList(growable: false);
    if (fences.isEmpty) {
      return Text.rich(
        TextSpan(style: widget.style, children: _parseInline(text)),
        textWidthBasis: TextWidthBasis.longestLine,
      );
    }

    final blocks = <Widget>[];
    var cursor = 0;
    for (final m in fences) {
      if (m.start > cursor) {
        final seg = text.substring(cursor, m.start).trimRight();
        if (seg.isNotEmpty) {
          blocks.add(
            Text.rich(
              TextSpan(style: widget.style, children: _parseInline(seg)),
            ),
          );
          blocks.add(const SizedBox(height: 6));
        }
      }
      final lang = (m.group(1) ?? '').trim();
      final code = (m.group(2) ?? '').trimRight();
      blocks.add(
        _CodeBlockCard(
          language: lang,
          code: code,
          outgoing: widget.outgoing,
          textColor: widget.style.color ?? TelegramColors.textPrimary,
        ),
      );
      cursor = m.end;
      if (cursor < text.length) {
        blocks.add(const SizedBox(height: 6));
      }
    }
    if (cursor < text.length) {
      final tail = text.substring(cursor).trimLeft();
      if (tail.isNotEmpty) {
        blocks.add(
          Text.rich(
            TextSpan(style: widget.style, children: _parseInline(tail)),
          ),
        );
      }
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: blocks,
    );
  }
}

class _CodeBlockCard extends StatelessWidget {
  const _CodeBlockCard({
    required this.language,
    required this.code,
    required this.outgoing,
    required this.textColor,
  });

  final String language;
  final String code;
  final bool outgoing;
  final Color textColor;

  @override
  Widget build(BuildContext context) {
    final bg = outgoing
        ? Colors.black.withValues(alpha: TelegramColors.isDark ? 0.28 : 0.08)
        : Colors.black.withValues(alpha: TelegramColors.isDark ? 0.32 : 0.06);
    final headerBg = Colors.black.withValues(
      alpha: TelegramColors.isDark ? 0.18 : 0.05,
    );
    return ClipRRect(
      borderRadius: BorderRadius.circular(10),
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: bg,
          border: Border(
            left: BorderSide(color: TelegramColors.accent, width: 2.5),
          ),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Container(
              color: headerBg,
              padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 3),
              child: Row(
                children: <Widget>[
                  Text(
                    language.isEmpty ? 'code' : language,
                    style: TextStyle(
                      fontSize: 11,
                      fontWeight: FontWeight.w600,
                      color: textColor.withValues(alpha: 0.72),
                    ),
                  ),
                  const Spacer(),
                  InkWell(
                    onTap: () {
                      Clipboard.setData(ClipboardData(text: code));
                      ScaffoldMessenger.of(context).showSnackBar(
                        const SnackBar(
                          content: Text('已复制代码块'),
                          duration: Duration(milliseconds: 900),
                        ),
                      );
                    },
                    borderRadius: BorderRadius.circular(6),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 5,
                        vertical: 2,
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          Icon(
                            Icons.copy_rounded,
                            size: 13,
                            color: textColor.withValues(alpha: 0.75),
                          ),
                          const SizedBox(width: 3),
                          Text(
                            '复制',
                            style: TextStyle(
                              fontSize: 11,
                              color: textColor.withValues(alpha: 0.75),
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                ],
              ),
            ),
            SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              padding: const EdgeInsets.fromLTRB(10, 7, 10, 8),
              child: Text(
                code,
                style: TextStyle(
                  fontFamily: 'monospace',
                  fontSize: 13,
                  height: 1.38,
                  color: textColor,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
