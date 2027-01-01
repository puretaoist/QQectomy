/// Telegram 13 悬浮毛玻璃输入岛（一整条圆角 22dp 胶囊，水平边距 7dp、离底 9dp、
/// 最小高 44dp；内部右侧 36dp 圆形发送钮 / 麦克风图标）。
library;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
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
    this.recordingElapsed = '',
    this.pendingFiles = const <PickedFileInfo>[],
    this.pendingFileName,
    this.pendingIsImage = false,
    this.sendOriginal = false,
    this.onToggleSendOriginal,
    this.replyToMessage,
    this.onCancelReply,
    this.editingMessage,
    this.onCancelEdit,
    this.ctrlEnterToSend = false,
    required this.onSend,
    required this.onPickAttachment,
    required this.onToggleVoice,
    required this.onCancelVoice,
    required this.onClearPendingFile,
    this.onRemovePendingFile,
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
  final String recordingElapsed;
  final List<PickedFileInfo> pendingFiles;
  final String? pendingFileName;
  final bool pendingIsImage;
  final bool sendOriginal;
  final VoidCallback? onToggleSendOriginal;
  final EchoMessage? replyToMessage;
  final VoidCallback? onCancelReply;
  final EchoMessage? editingMessage;
  final VoidCallback? onCancelEdit;
  final bool ctrlEnterToSend;
  final VoidCallback onSend;
  final VoidCallback onPickAttachment;
  final VoidCallback onToggleVoice;
  final VoidCallback onCancelVoice;
  final VoidCallback onClearPendingFile;
  final ValueChanged<int>? onRemovePendingFile;
  final VoidCallback onToggleStickers;

  @override
  Widget build(BuildContext context) {
    final hasFiles = pendingFiles.isNotEmpty || pendingFileName != null;
    final showSend = hasText || hasFiles || editingMessage != null;
    final bottomInset =
        includeBottomInset ? MediaQuery.viewPaddingOf(context).bottom : 0.0;
    final isEditing = editingMessage != null;
    final isReplying = !isEditing && replyToMessage != null;
    final filesLabel = pendingFiles.length > 1
        ? '待发 ${pendingFiles.length} 个附件：${pendingFiles.first.name} 等'
        : '待发附件：${pendingFiles.isNotEmpty ? pendingFiles.first.name : (pendingFileName ?? '')}';

    return Padding(
      padding: EdgeInsets.fromLTRB(7, 0, 7, 9 + bottomInset),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 740),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              _animatedStrip(
                visible: isEditing || isReplying,
                keyName: isEditing ? 'edit-msg-strip' : 'reply-msg-strip',
                padding: const EdgeInsets.only(
                  left: 14,
                  right: 6,
                  top: 5,
                  bottom: 5,
                ),
                icon: isEditing ? Icons.edit_rounded : Icons.reply_rounded,
                iconColor: TelegramColors.accent,
                text: isEditing
                    ? '编辑消息：${editingMessage?.body ?? ''}'
                    : isReplying
                        ? '回复 ${replyToMessage?.senderName ?? ''}：${stickerPreviewText(replyToMessage?.body, replyToMessage?.attachmentName)}'
                        : '',
                maxLines: 1,
                trailing: IconButton(
                  visualDensity: VisualDensity.compact,
                  icon: Icon(
                    Icons.close_rounded,
                    size: 18,
                    color: TelegramColors.textSecondary,
                  ),
                  onPressed: isEditing ? onCancelEdit : onCancelReply,
                ),
              ),
              _animatedStrip(
                visible: recording,
                keyName: 'voice-rec-strip',
                padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 6),
                icon: Icons.mic_rounded,
                iconColor: TelegramColors.danger,
                text: recordingElapsed.isEmpty
                    ? '正在录制语音（AAC 32kbps）… 点右侧停止'
                    : '正在录制语音 $recordingElapsed … 点右侧停止',
                maxLines: 2,
                trailing: TextButton(
                  onPressed: onCancelVoice,
                  style: TextButton.styleFrom(visualDensity: VisualDensity.compact),
                  child: const Text('取消'),
                ),
              ),
              _animatedStrip(
                visible: hasFiles,
                keyName: 'pending-file-strip',
                padding: const EdgeInsets.only(left: 14, right: 6, top: 4, bottom: 4),
                icon: pendingIsImage
                    ? Icons.image_outlined
                    : Icons.attach_file_rounded,
                iconColor: TelegramColors.accent,
                text: filesLabel,
                maxLines: 1,
                trailing: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    if (pendingFiles.length > 1 && onRemovePendingFile != null)
                      TextButton(
                        onPressed: () =>
                            onRemovePendingFile!(pendingFiles.length - 1),
                        style: TextButton.styleFrom(
                          visualDensity: VisualDensity.compact,
                          padding: const EdgeInsets.symmetric(horizontal: 6),
                        ),
                        child: const Text('移除末项'),
                      ),
                    if (pendingIsImage && onToggleSendOriginal != null)
                      TextButton(
                        onPressed: onToggleSendOriginal,
                        style: TextButton.styleFrom(
                          visualDensity: VisualDensity.compact,
                          padding: const EdgeInsets.symmetric(horizontal: 8),
                          foregroundColor: sendOriginal
                              ? TelegramColors.accent
                              : TelegramColors.textSecondary,
                        ),
                        child: Text(sendOriginal ? '✓ 原图' : '原图'),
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
                          child: Focus(
                            onKeyEvent: (_, event) {
                              if (event is! KeyDownEvent) {
                                return KeyEventResult.ignored;
                              }
                              final isEnter =
                                  event.logicalKey == LogicalKeyboardKey.enter ||
                                      event.logicalKey ==
                                          LogicalKeyboardKey.numpadEnter;
                              if (!isEnter) return KeyEventResult.ignored;
                              final hw = HardwareKeyboard.instance;
                              if (ctrlEnterToSend) {
                                if (hw.isControlPressed || hw.isMetaPressed) {
                                  onSend();
                                  return KeyEventResult.handled;
                                }
                                return KeyEventResult.ignored;
                              } else {
                                if (!hw.isShiftPressed &&
                                    !hw.isAltPressed &&
                                    !hw.isControlPressed &&
                                    !hw.isMetaPressed) {
                                  onSend();
                                  return KeyEventResult.handled;
                                }
                                return KeyEventResult.ignored;
                              }
                            },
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
                              textInputAction: ctrlEnterToSend
                                  ? TextInputAction.newline
                                  : TextInputAction.send,
                              onSubmitted: ctrlEnterToSend ? null : (_) => onSend(),
                              decoration: InputDecoration(
                                filled: false,
                                hintText: isEditing ? '编辑消息内容' : '消息',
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
                                                : isEditing
                                                    ? const Icon(
                                                        Icons.check_rounded,
                                                        color: Colors.white,
                                                        size: 20,
                                                      )
                                                    : const Icon(
                                                        Icons
                                                            .arrow_upward_rounded,
                                                        color: Colors.white,
                                                        size: 22,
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

Widget _animatedStrip({
  required bool visible,
  required String keyName,
  required EdgeInsetsGeometry padding,
  required IconData icon,
  required Color iconColor,
  required String text,
  required int maxLines,
  required Widget trailing,
}) =>
    AnimatedSwitcher(
      duration: Motion.fast,
      switchInCurve: Motion.enter,
      switchOutCurve: Motion.exit,
      transitionBuilder: (child, anim) => SizeTransition(
        sizeFactor: anim,
        alignment: Alignment.bottomCenter,
        child: FadeTransition(opacity: anim, child: child),
      ),
      child: !visible
          ? const SizedBox.shrink()
          : Padding(
              key: ValueKey<String>(keyName),
              padding: const EdgeInsets.only(bottom: 6),
              child: GlassSurface.capsule(
                radius: 18,
                padding: padding,
                child: Row(
                  children: <Widget>[
                    Icon(icon, color: iconColor, size: 18),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Text(
                        text,
                        maxLines: maxLines,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontSize: 13.5,
                          color: TelegramColors.textPrimary,
                        ),
                      ),
                    ),
                    trailing,
                  ],
                ),
              ),
            ),
    );
