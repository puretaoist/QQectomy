/// Telegram 13 悬浮毛玻璃胶囊输入栏（左右留白 8dp、壁纸从下方透出，
/// 150ms 平滑长高、输入时回形针微缩隐藏、右侧独立圆形发送/语音按钮）。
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
    required this.hasText,
    required this.sending,
    required this.recording,
    this.pendingFileName,
    required this.onSend,
    required this.onPickAttachment,
    required this.onToggleVoice,
    required this.onCancelVoice,
    required this.onClearPendingFile,
  });

  /// 浮层在列表底部的留白基准（48dp 胶囊 + 8dp 离底 + 安全区）。
  static double reserve(BuildContext context) =>
      60 + MediaQuery.viewPaddingOf(context).bottom;

  final TextEditingController controller;
  final bool hasText;
  final bool sending;
  final bool recording;
  final String? pendingFileName;
  final VoidCallback onSend;
  final VoidCallback onPickAttachment;
  final VoidCallback onToggleVoice;
  final VoidCallback onCancelVoice;
  final VoidCallback onClearPendingFile;

  @override
  Widget build(BuildContext context) {
    final showSend = hasText || pendingFileName != null;
    final bottomInset = MediaQuery.viewPaddingOf(context).bottom;

    return Padding(
      padding: EdgeInsets.fromLTRB(8, 0, 8, 8 + bottomInset),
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

              // 主输入行：左侧毛玻璃输入胶囊 + 右侧独立 48dp 圆钮
              AnimatedSize(
                duration: const Duration(milliseconds: 150),
                curve: Curves.easeOutCubic,
                alignment: Alignment.bottomCenter,
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.end,
                  children: <Widget>[
                    Expanded(
                      child: GlassSurface.capsule(
                        radius: 24,
                        padding: EdgeInsets.zero,
                        child: ConstrainedBox(
                          constraints: const BoxConstraints(minHeight: 48),
                          child: Row(
                            crossAxisAlignment: CrossAxisAlignment.end,
                            children: <Widget>[
                              const SizedBox(width: 16),
                              Expanded(
                                child: TextField(
                                  controller: controller,
                                  minLines: 1,
                                  maxLines: 6,
                                  cursorColor: TelegramColors.accent,
                                  style: TextStyle(
                                    color: TelegramColors.textPrimary,
                                    fontSize: 16.5,
                                    height: 1.32,
                                  ),
                                  textInputAction: TextInputAction.send,
                                  onSubmitted: (_) => onSend(),
                                  decoration: InputDecoration(
                                    hintText: '消息',
                                    hintStyle: TextStyle(
                                      color: TelegramColors.textMuted,
                                      fontSize: 16.5,
                                    ),
                                    border: InputBorder.none,
                                    isDense: true,
                                    contentPadding: const EdgeInsets.symmetric(
                                      vertical: 12,
                                    ),
                                  ),
                                ),
                              ),
                              // 输入文字时回形针按 TG 100ms 缩放淡出，避免挤占空间
                              AnimatedOpacity(
                                opacity: hasText ? 0 : 1,
                                duration: const Duration(milliseconds: 110),
                                child: AnimatedScale(
                                  scale: hasText ? 0.5 : 1,
                                  duration: const Duration(milliseconds: 110),
                                  curve: Curves.easeOut,
                                  child: IgnorePointer(
                                    ignoring: hasText,
                                    child: IconButton(
                                      tooltip: '添加图片/视频/文件（自动走邮箱兜底）',
                                      onPressed: onPickAttachment,
                                      icon: Icon(
                                        Icons.attach_file_rounded,
                                        color: TelegramColors.textSecondary,
                                        size: 22,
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
                    const SizedBox(width: 7),
                    // 右侧 48dp 独立圆钮：发送（品牌蓝实心）↔ 语音（毛玻璃）
                    PressableScale(
                      scale: 0.92,
                      child: AnimatedSwitcher(
                        duration: const Duration(milliseconds: 160),
                        switchInCurve: Curves.easeOutBack,
                        switchOutCurve: Curves.easeIn,
                        transitionBuilder: (child, anim) => FadeTransition(
                          opacity: anim,
                          child: ScaleTransition(
                            scale: Tween<double>(begin: 0.45, end: 1.0).animate(
                              anim,
                            ),
                            child: child,
                          ),
                        ),
                        child: showSend
                            ? Material(
                                key: const ValueKey<String>('fab-send'),
                                color: TelegramColors.accent,
                                shape: const CircleBorder(),
                                elevation: 2,
                                shadowColor: TelegramColors.accent.withValues(
                                  alpha: 0.35,
                                ),
                                child: InkWell(
                                  customBorder: const CircleBorder(),
                                  onTap: sending ? null : onSend,
                                  child: SizedBox(
                                    width: 48,
                                    height: 48,
                                    child: Center(
                                      child: sending
                                          ? const SizedBox(
                                              width: 20,
                                              height: 20,
                                              child: CircularProgressIndicator(
                                                strokeWidth: 2.2,
                                                color: Colors.white,
                                              ),
                                            )
                                          : const Icon(
                                              Icons.arrow_upward_rounded,
                                              color: Colors.white,
                                              size: 24,
                                            ),
                                    ),
                                  ),
                                ),
                              )
                            : GlassSurface.capsule(
                                key: ValueKey<String>(
                                  recording ? 'fab-stop-mic' : 'fab-mic',
                                ),
                                radius: 24,
                                padding: EdgeInsets.zero,
                                child: Material(
                                  color: recording
                                      ? TelegramColors.danger.withValues(
                                          alpha: 0.22,
                                        )
                                      : Colors.transparent,
                                  child: InkWell(
                                    customBorder: const CircleBorder(),
                                    onTap: onToggleVoice,
                                    child: SizedBox(
                                      width: 48,
                                      height: 48,
                                      child: Icon(
                                        recording
                                            ? Icons.stop_rounded
                                            : Icons.mic_none_rounded,
                                        color: recording
                                            ? TelegramColors.danger
                                            : TelegramColors.textSecondary,
                                        size: 24,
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
            ],
          ),
        ),
      ),
    );
  }
}
