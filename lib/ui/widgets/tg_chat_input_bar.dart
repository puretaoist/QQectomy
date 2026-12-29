/// Telegram 13 悬浮毛玻璃输入岛（一整条圆角 22dp 胶囊，水平边距 7dp、离底 9dp、
/// 最小高 44dp；内部右侧 36dp 圆形发送钮 / 麦克风图标）。
library;

import 'package:flutter/material.dart';

import '../theme/motion.dart';
import '../theme/telegram_theme.dart';
import 'glass_surface.dart';
import 'tg_animations.dart';

class TgChatInputBar extends StatelessWidget {
  const TgChatInputBar({
    super.key,
    required this.controller,
    this.focusNode,
    this.onInputTap,
    this.includeBottomInset = true,
    required this.hasText,
    required this.sending,
    required this.recording,
    this.pendingFileName,
    required this.onSend,
    required this.onPickAttachment,
    required this.onToggleVoice,
    required this.onCancelVoice,
    required this.onClearPendingFile,
    required this.onToggleStickers,
  });

  /// 输入岛本体 44dp + 离底 9dp + 顶部余量 4dp + 安全区。
  static double reserve(BuildContext context) =>
      57 + MediaQuery.viewPaddingOf(context).bottom;

  final TextEditingController controller;
  final FocusNode? focusNode;
  final VoidCallback? onInputTap;
  final bool includeBottomInset;
  final bool hasText;
  final bool sending;
  final bool recording;
  final String? pendingFileName;
  final VoidCallback onSend;
  final VoidCallback onPickAttachment;
  final VoidCallback onToggleVoice;
  final VoidCallback onCancelVoice;
  final VoidCallback onClearPendingFile;
  final VoidCallback onToggleStickers;

  @override
  Widget build(BuildContext context) {
    final showSend = hasText || pendingFileName != null;
    final bottomInset =
        includeBottomInset ? MediaQuery.viewPaddingOf(context).bottom : 0.0;

    return Padding(
      padding: EdgeInsets.fromLTRB(7, 0, 7, 9 + bottomInset),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 740),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              // 录音提示条（平滑展开/收起）
              AnimatedSwitcher(
                duration: Motion.fast,
                switchInCurve: Motion.enter,
                switchOutCurve: Motion.exit,
                transitionBuilder: (child, anim) => SizeTransition(
                  sizeFactor: anim,
                  alignment: Alignment.bottomCenter,
                  child: FadeTransition(opacity: anim, child: child),
                ),
                child: !recording
                    ? const SizedBox.shrink()
                    : Padding(
                        key: const ValueKey<String>('voice-rec-strip'),
                        padding: const EdgeInsets.only(bottom: 6),
                        child: GlassSurface.capsule(
                          radius: 18,
                          padding: const EdgeInsets.symmetric(
                            horizontal: 14,
                            vertical: 6,
                          ),
                          child: Row(
                            children: <Widget>[
                              Icon(
                                Icons.mic_rounded,
                                color: TelegramColors.danger,
                                size: 18,
                              ),
                              const SizedBox(width: 8),
                              Expanded(
                                child: Text(
                                  '正在录制语音（AAC 32kbps）… 点右侧停止',
                                  maxLines: 2,
                                  overflow: TextOverflow.ellipsis,
                                  style: TextStyle(
                                    fontSize: 13.5,
                                    color: TelegramColors.textPrimary,
                                  ),
                                ),
                              ),
                              TextButton(
                                onPressed: onCancelVoice,
                                style: TextButton.styleFrom(
                                  visualDensity: VisualDensity.compact,
                                ),
                                child: const Text('取消'),
                              ),
                            ],
                          ),
                        ),
                      ),
              ),

              // 待发附件条（平滑展开/收起）
              AnimatedSwitcher(
                duration: Motion.fast,
                switchInCurve: Motion.enter,
                switchOutCurve: Motion.exit,
                transitionBuilder: (child, anim) => SizeTransition(
                  sizeFactor: anim,
                  alignment: Alignment.bottomCenter,
                  child: FadeTransition(opacity: anim, child: child),
                ),
                child: pendingFileName == null
                    ? const SizedBox.shrink()
                    : Padding(
                        key: const ValueKey<String>('pending-file-strip'),
                        padding: const EdgeInsets.only(bottom: 6),
                        child: GlassSurface.capsule(
                          radius: 18,
                          padding: const EdgeInsets.only(
                            left: 14,
                            right: 6,
                            top: 4,
                            bottom: 4,
                          ),
                          child: Row(
                            children: <Widget>[
                              Icon(
                                Icons.mail_outline_rounded,
                                size: 18,
                                color: TelegramColors.accent,
                              ),
                              const SizedBox(width: 8),
                              Expanded(
                                child: Text(
                                  '待发附件（自动走邮箱兜底）：$pendingFileName',
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: TextStyle(
                                    fontSize: 13.5,
                                    color: TelegramColors.textPrimary,
                                  ),
                                ),
                              ),
                              IconButton(
                                visualDensity: VisualDensity.compact,
                                icon: Icon(
                                  Icons.close_rounded,
                                  size: 18,
                                  color: TelegramColors.textSecondary,
                                ),
                                onPressed: onClearPendingFile,
                              ),
                            ],
                          ),
                        ),
                      ),
              ),

              // 主输入岛：回形针、输入框、发送/语音同处一条玻璃胶囊内
              AnimatedSize(
                duration: const Duration(milliseconds: 150),
                curve: Curves.easeOutCubic,
                alignment: Alignment.bottomCenter,
                child: GlassSurface.input(
                  radius: TelegramMetrics.inputRadius,
                  padding: EdgeInsets.zero,
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(minHeight: 44),
                    child: Row(
                      crossAxisAlignment: CrossAxisAlignment.end,
                      children: <Widget>[
                        const SizedBox(width: 13),
                        Expanded(
                          child: TextField(
                            controller: controller,
                            focusNode: focusNode,
                            onTap: onInputTap,
                            minLines: 1,
                            maxLines: 6,
                            cursorColor: TelegramColors.accent,
                            style: TextStyle(
                              color: TelegramColors.textPrimary,
                              fontSize: 18,
                              height: 1.3,
                            ),
                            textInputAction: TextInputAction.send,
                            onSubmitted: (_) => onSend(),
                            decoration: InputDecoration(
                              filled: false,
                              hintText: '消息',
                              hintStyle: TextStyle(
                                color: TelegramColors.glassIcon,
                                fontSize: 18,
                              ),
                              border: InputBorder.none,
                              enabledBorder: InputBorder.none,
                              focusedBorder: InputBorder.none,
                              isDense: true,
                              contentPadding: const EdgeInsets.only(
                                top: 10,
                                bottom: 11,
                              ),
                            ),
                          ),
                        ),
                        // 输入文字时回形针按 TG 110ms 缩放淡出，避免挤占空间
                        AnimatedSize(
                          duration: const Duration(milliseconds: 110),
                          alignment: Alignment.centerRight,
                          child: hasText
                              ? const SizedBox(height: 44)
                              : Tooltip(
                                  message: '添加图片、视频或文件',
                                  child: InkResponse(
                                    onTap: onPickAttachment,
                                    radius: 22,
                                    child: SizedBox.square(
                                      dimension: 44,
                                      child: Icon(
                                        Icons.attach_file_rounded,
                                        color: TelegramColors.glassIcon,
                                        size: 23,
                                      ),
                                    ),
                                  ),
                                ),
                        ),
                        Tooltip(
                          message: '贴纸表情',
                          child: InkResponse(
                            onTap: onToggleStickers,
                            radius: 22,
                            child: SizedBox.square(
                              dimension: 40,
                              child: Icon(
                                Icons.emoji_emotions_outlined,
                                color: TelegramColors.glassIcon,
                                size: 22,
                              ),
                            ),
                          ),
                        ),
                        Padding(
                          padding: const EdgeInsets.only(right: 4, bottom: 4),
                          child: PressableScale(
                            scale: 0.92,
                            child: SizedBox(
                              width: 36,
                              height: 36,
                              child: AnimatedSwitcher(
                                duration: const Duration(milliseconds: 160),
                                switchInCurve: Curves.easeOutBack,
                                switchOutCurve: Curves.easeIn,
                                transitionBuilder: (child, anim) =>
                                    FadeTransition(
                                  opacity: anim,
                                  child: ScaleTransition(
                                    scale: Tween<double>(
                                      begin: 0.55,
                                      end: 1.0,
                                    ).animate(anim),
                                    child: child,
                                  ),
                                ),
                                child: showSend
                                    ? Material(
                                        key: const ValueKey<String>('fab-send'),
                                        color: TelegramColors.accent,
                                        shape: const CircleBorder(),
                                        child: InkWell(
                                          customBorder: const CircleBorder(),
                                          onTap: sending ? null : onSend,
                                          child: Center(
                                            child: sending
                                                ? const SizedBox(
                                                    width: 16,
                                                    height: 16,
                                                    child:
                                                        CircularProgressIndicator(
                                                      strokeWidth: 2,
                                                      color: Colors.white,
                                                    ),
                                                  )
                                                : const CustomPaint(
                                                    size: Size(20, 20),
                                                    painter:
                                                        _SendGlyphPainter(),
                                                  ),
                                          ),
                                        ),
                                      )
                                    : Material(
                                        key: ValueKey<String>(
                                          recording
                                              ? 'fab-stop-mic'
                                              : 'fab-mic',
                                        ),
                                        color: Colors.transparent,
                                        shape: const CircleBorder(),
                                        child: InkWell(
                                          customBorder: const CircleBorder(),
                                          onTap: onToggleVoice,
                                          child: Center(
                                            child: Icon(
                                              recording
                                                  ? Icons.stop_rounded
                                                  : Icons.mic_none_rounded,
                                              color: recording
                                                  ? TelegramColors.danger
                                                  : TelegramColors.glassIcon,
                                              size: 23,
                                            ),
                                          ),
                                        ),
                                      ),
                              ),
                            ),
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// 白色纸飞机发送图标（形状参考 Telegram `send_plane_24`，72x72 视图）。
class _SendGlyphPainter extends CustomPainter {
  const _SendGlyphPainter();

  @override
  void paint(Canvas canvas, Size size) {
    final s = size.width / 72.0;
    final path = Path()
      ..moveTo(6.0 * s, 34.5 * s)
      ..lineTo(64.5 * s, 7.5 * s)
      ..lineTo(53.0 * s, 63.5 * s)
      ..lineTo(37.5 * s, 45.0 * s)
      ..close();
    final paint = Paint()
      ..color = Colors.white
      ..style = PaintingStyle.fill;
    canvas.drawPath(path, paint);
    // 折线：机翼与机身的折痕留白
    final fold = Paint()
      ..color = TelegramColors.accent
      ..style = PaintingStyle.stroke
      ..strokeWidth = 2.2 * s
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round;
    canvas.drawPath(
      Path()
        ..moveTo(23.5 * s, 38.0 * s)
        ..lineTo(64.5 * s, 7.5 * s),
      fold,
    );
    canvas.drawPath(
      Path()
        ..moveTo(23.5 * s, 38.0 * s)
        ..lineTo(37.5 * s, 45.0 * s),
      fold,
    );
  }

  @override
  bool shouldRepaint(_SendGlyphPainter oldDelegate) => false;
}
