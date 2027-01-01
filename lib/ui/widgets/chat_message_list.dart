/// 聊天消息流列表、日期分隔胶囊与活跃 P2P 文件传输进度浮层（从 `chat_pane.dart` 解耦）。
library;

import 'package:flutter/material.dart';

import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import 'chat_wallpaper.dart';
import 'glass_surface.dart';
import 'message_bubble.dart';
import 'tg_animations.dart';

class ChatMessageList extends StatelessWidget {
  const ChatMessageList({
    super.key,
    required this.conversationId,
    required this.messages,
    required this.isGroup,
    required this.prefs,
    required this.scrollController,
    required this.topPadding,
    required this.bottomPadding,
    required this.loadingOlder,
    required this.highlightQuery,
    required this.highlightMessageId,
    required this.keyForMessage,
    required this.shouldAnimate,
    required this.avatarPathForSender,
    this.isBotSender,
    required this.onOpenBubbleMenu,
    this.myPubkey = '',
    this.onSwipeReply,
    this.onTapReply,
    this.onToggleReaction,
    this.selectionMode = false,
    this.selectedIds = const <String>{},
    this.onToggleSelect,
  });

  final String conversationId;
  final List<EchoMessage> messages;
  final bool isGroup;
  final UiPrefs prefs;
  final ScrollController scrollController;
  final double topPadding;
  final double bottomPadding;
  final bool loadingOlder;
  final String? highlightQuery;
  final String? highlightMessageId;
  final GlobalKey Function(String messageId) keyForMessage;
  final bool Function(EchoMessage message) shouldAnimate;
  final String? Function(String senderId) avatarPathForSender;
  final bool Function(String senderId)? isBotSender;
  final void Function(BuildContext bubbleCtx, EchoMessage message)
      onOpenBubbleMenu;
  final String myPubkey;
  final ValueChanged<EchoMessage>? onSwipeReply;
  final ValueChanged<String>? onTapReply;
  final void Function(EchoMessage message, String emoji)? onToggleReaction;
  final bool selectionMode;
  final Set<String> selectedIds;
  final ValueChanged<EchoMessage>? onToggleSelect;

  @override
  Widget build(BuildContext context) => ChatWallpaperBackground(
        wallpaperId: prefs.wallpaperId,
        pattern: prefs.wallpaperPattern,
        patternOpacity: prefs.wallpaperPatternOpacity,
        customImagePath: prefs.customWallpaperPath,
        blur: prefs.wallpaperBlur,
        child: messages.isEmpty
            ? Center(
                child: Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 16,
                    vertical: 10,
                  ),
                  decoration: BoxDecoration(
                    color: Colors.black.withValues(alpha: 0.28),
                    borderRadius: BorderRadius.circular(16),
                  ),
                  child: const Text(
                    '暂无消息，输入内容开始加密对话',
                    style: TextStyle(
                      color: Colors.white,
                      fontSize: 14,
                    ),
                  ),
                ),
              )
            : NotificationListener<ScrollNotification>(
                onNotification: (n) {
                  if (n is ScrollStartNotification && n.dragDetails != null) {
                    FocusScope.of(context).unfocus();
                  }
                  return false;
                },
                child: ListView.builder(
                  key: ValueKey<String>('msglist-$conversationId'),
                  controller: scrollController,
                  reverse: true,
                  padding: EdgeInsets.only(
                    top: topPadding,
                    bottom: bottomPadding,
                  ),
                  itemCount: messages.length + (loadingOlder ? 1 : 0),
                  itemBuilder: (ctx, revIdx) {
                    if (loadingOlder && revIdx == messages.length) {
                      return const Padding(
                        padding: EdgeInsets.symmetric(vertical: 12),
                        child: Center(
                          child: SizedBox(
                            width: 20,
                            height: 20,
                            child: CircularProgressIndicator(
                              strokeWidth: 2,
                            ),
                          ),
                        ),
                      );
                    }
                    final idx = messages.length - 1 - revIdx;
                    final cur = messages[idx];
                    final prev = idx > 0 ? messages[idx - 1] : null;
                    final next =
                        idx + 1 < messages.length ? messages[idx + 1] : null;

                    final showDateChip =
                        prev == null || !_sameDay(prev.createdAt, cur.createdAt);
                    final isFirst = showDateChip ||
                        prev.senderId != cur.senderId ||
                        prev.outgoing != cur.outgoing ||
                        (cur.createdAt - prev.createdAt).abs() > 180;
                    final isLast = next == null ||
                        !_sameDay(cur.createdAt, next.createdAt) ||
                        next.senderId != cur.senderId ||
                        next.outgoing != cur.outgoing ||
                        (next.createdAt - cur.createdAt).abs() > 180;

                    final animate = shouldAnimate(cur);

                    Widget bubble = KeyedSubtree(
                      key: keyForMessage(cur.id),
                      child: Builder(
                        builder: (bCtx) => PressableScale(
                          scale: 0.985,
                          child: GestureDetector(
                            behavior: HitTestBehavior.translucent,
                            onTap: selectionMode
                                ? () => onToggleSelect?.call(cur)
                                : () => onOpenBubbleMenu(bCtx, cur),
                            child: MessageBubble(
                              message: cur,
                              onLongPress: selectionMode
                                  ? () => onToggleSelect?.call(cur)
                                  : () => onOpenBubbleMenu(bCtx, cur),
                              showSender: isGroup,
                              senderIsBot:
                                  isBotSender?.call(cur.senderId) ?? false,
                              isFirst: isFirst,
                              isLast: isLast,
                              bubbleRadius: prefs.bubbleRadius,
                              avatarCorners: prefs.avatarCorners,
                              timeWithSeconds: prefs.timeWithSeconds,
                              useGradient: prefs.bubbleGradient,
                              avatarPath: avatarPathForSender(cur.senderId),
                              highlightQuery: highlightQuery,
                              highlighted: highlightMessageId == cur.id,
                              myPubkey: myPubkey,
                              onTapReply: onTapReply,
                              onToggleReaction: onToggleReaction == null
                                  ? null
                                  : (emoji) => onToggleReaction!(cur, emoji),
                              selectionMode: selectionMode,
                              selected: selectedIds.contains(cur.id),
                            ),
                          ),
                        ),
                      ),
                    );

                    if (!selectionMode &&
                        !cur.recalled &&
                        onSwipeReply != null) {
                      bubble = Dismissible(
                        key: ValueKey<String>('swipe-${cur.id}'),
                        direction: DismissDirection.endToStart,
                        dismissThresholds: const <DismissDirection, double>{
                          DismissDirection.endToStart: 0.16,
                        },
                        confirmDismiss: (_) async {
                          onSwipeReply!(cur);
                          return false;
                        },
                        background: Align(
                          alignment: Alignment.centerRight,
                          child: Padding(
                            padding: const EdgeInsets.only(right: 18),
                            child: CircleAvatar(
                              radius: 16,
                              backgroundColor: Colors.black
                                  .withValues(alpha: 0.25),
                              child: const Icon(
                                Icons.reply_rounded,
                                size: 18,
                                color: Colors.white,
                              ),
                            ),
                          ),
                        ),
                        child: bubble,
                      );
                    }

                    bubble = BubbleEntrance(
                      key: ValueKey<String>('be-${cur.id}'),
                      animate: animate,
                      alignment: cur.outgoing
                          ? Alignment.bottomRight
                          : Alignment.bottomLeft,
                      slideBegin: cur.outgoing
                          ? const Offset(0.06, 0.32)
                          : const Offset(-0.05, 0.22),
                      scaleBegin: cur.outgoing ? 0.72 : 0.86,
                      child: bubble,
                    );

                    if (!showDateChip) return bubble;
                    return Column(
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        _DateChip(unixSecs: cur.createdAt),
                        bubble,
                      ],
                    );
                  },
                ),
              ),
      );

  static bool _sameDay(int a, int b) {
    final da = DateTime.fromMillisecondsSinceEpoch(a * 1000);
    final db = DateTime.fromMillisecondsSinceEpoch(b * 1000);
    return da.year == db.year && da.month == db.month && da.day == db.day;
  }
}

class ActiveTransfersOverlay extends StatelessWidget {
  const ActiveTransfersOverlay({
    super.key,
    required this.transfers,
    required this.onCancel,
  });

  final List<EchoP2pTransferProgress> transfers;
  final ValueChanged<String> onCancel;

  @override
  Widget build(BuildContext context) => Column(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          for (final tr in transfers)
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: GlassSurface.capsule(
                radius: 16,
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 8,
                ),
                child: Row(
                  children: <Widget>[
                    Icon(
                      tr.outgoing
                          ? Icons.upload_rounded
                          : Icons.download_rounded,
                      size: 18,
                      color: TelegramColors.accent,
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          Text(
                            'P2P ${tr.outgoing ? "发送" : "接收"} ${tr.fileName} (${(tr.fraction * 100).round()}%)',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              fontSize: 12.5,
                              color: TelegramColors.textPrimary,
                            ),
                          ),
                          const SizedBox(height: 4),
                          LinearProgressIndicator(
                            value: tr.fraction,
                            minHeight: 3,
                            borderRadius: BorderRadius.circular(2),
                          ),
                        ],
                      ),
                    ),
                    IconButton(
                      tooltip: '取消 P2P 传输',
                      visualDensity: VisualDensity.compact,
                      icon: Icon(
                        Icons.close_rounded,
                        size: 17,
                        color: TelegramColors.textSecondary,
                      ),
                      onPressed: () => onCancel(tr.transferId),
                    ),
                  ],
                ),
              ),
            ),
        ],
      );
}

class _DateChip extends StatelessWidget {
  const _DateChip({required this.unixSecs});
  final int unixSecs;

  @override
  Widget build(BuildContext context) {
    final dt = DateTime.fromMillisecondsSinceEpoch(unixSecs * 1000);
    final now = DateTime.now();
    final String label;
    if (dt.year == now.year && dt.month == now.month && dt.day == now.day) {
      label = '今天';
    } else if (dt.year == now.year) {
      label = '${dt.month}月${dt.day}日';
    } else {
      label = '${dt.year}年${dt.month}月${dt.day}日';
    }
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 8),
      child: Center(
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 3.5),
          decoration: BoxDecoration(
            color: TelegramColors.isDark
                ? Colors.black.withValues(alpha: 0.36)
                : Colors.black.withValues(alpha: 0.22),
            borderRadius: BorderRadius.circular(TelegramMetrics.dateChipRadius),
          ),
          child: Text(
            label,
            style: const TextStyle(
              color: Colors.white,
              fontSize: TelegramMetrics.fontDateChip,
              fontWeight: FontWeight.w500,
            ),
          ),
        ),
      ),
    );
  }
}
