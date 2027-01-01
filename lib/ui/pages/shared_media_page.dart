/// Telegram 风格会话共享媒体与文件汇总页（图片 / 视频 / 语音 / 文件 / 链接）。
library;

import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../prefs/ui_prefs.dart';
import '../theme/telegram_theme.dart';
import '../widgets/media_viewers.dart';
import '../widgets/telegram_list_item.dart';
import '../widgets/tg_action_bar.dart';

class SharedMediaPage extends ConsumerStatefulWidget {
  const SharedMediaPage({
    super.key,
    required this.ctrl,
    required this.conversation,
  });

  final EchoController ctrl;
  final EchoConversation conversation;

  @override
  ConsumerState<SharedMediaPage> createState() => _SharedMediaPageState();
}

class _SharedMediaPageState extends ConsumerState<SharedMediaPage> {
  static const List<({String id, String label})> _tabs =
      <({String id, String label})>[
    (id: 'images', label: '图片'),
    (id: 'videos', label: '视频'),
    (id: 'audio', label: '语音'),
    (id: 'files', label: '文件'),
    (id: 'links', label: '链接'),
  ];

  final Map<String, Future<List<EchoMessage>>> _futures =
      <String, Future<List<EchoMessage>>>{};

  @override
  void initState() {
    super.initState();
    for (final tab in _tabs) {
      _futures[tab.id] = widget.ctrl.listConversationMedia(
        conversationId: widget.conversation.id,
        category: tab.id,
      );
    }
  }

  static final RegExp _urlRegex = RegExp(r'https?://[^\s<>]+');

  @override
  Widget build(BuildContext context) {
    applyThemePalette(ref);
    final topInset = MediaQuery.viewPaddingOf(context).top;
    return DefaultTabController(
      length: _tabs.length,
      child: Scaffold(
        backgroundColor: TelegramColors.bgApp,
        body: Column(
          children: <Widget>[
            TgActionBar(
              topInset: topInset,
              title: '共享媒体与文件',
              subtitle: widget.conversation.title,
              onBack: () => Navigator.of(context).pop(),
            ),
            Material(
              color: TelegramColors.bgHeader,
              child: TabBar(
                isScrollable: false,
                indicatorColor: TelegramColors.accent,
                labelColor: TelegramColors.accent,
                unselectedLabelColor: TelegramColors.textSecondary,
                tabs: <Tab>[
                  for (final tab in _tabs) Tab(text: tab.label),
                ],
              ),
            ),
            const Divider(),
            Expanded(
              child: TabBarView(
                children: <Widget>[
                  for (final tab in _tabs)
                    FutureBuilder<List<EchoMessage>>(
                      future: _futures[tab.id],
                      builder: (ctx, snap) {
                        if (snap.connectionState == ConnectionState.waiting) {
                          return const Center(
                            child: CircularProgressIndicator(strokeWidth: 2),
                          );
                        }
                        final items = snap.data ?? const <EchoMessage>[];
                        if (items.isEmpty) {
                          return Center(
                            child: Text(
                              '暂无${tab.label}记录',
                              style: TextStyle(
                                color: TelegramColors.textSecondary,
                              ),
                            ),
                          );
                        }
                        if (tab.id == 'images') {
                          return _buildImageGrid(ctx, items);
                        }
                        return _buildList(ctx, tab.id, items);
                      },
                    ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildImageGrid(BuildContext context, List<EchoMessage> items) =>
      GridView.builder(
        padding: const EdgeInsets.all(6),
        gridDelegate: const SliverGridDelegateWithFixedCrossAxisCount(
          crossAxisCount: 3,
          mainAxisSpacing: 4,
          crossAxisSpacing: 4,
        ),
        itemCount: items.length,
        itemBuilder: (ctx, i) {
          final m = items[i];
          final path = m.attachmentPath;
          final exists =
              path != null && path.isNotEmpty && File(path).existsSync();
          return GestureDetector(
            onTap: exists
                ? () => Navigator.of(ctx).push(
                      MaterialPageRoute<void>(
                        builder: (_) => EchoImageViewerPage(
                          pathOrUrl: path,
                          title: m.attachmentName ?? '图片',
                        ),
                      ),
                    )
                : null,
            child: ClipRRect(
              borderRadius: BorderRadius.circular(8),
              child: exists
                  ? Image.file(
                      File(path),
                      fit: BoxFit.cover,
                      cacheWidth: 320,
                    )
                  : Container(
                      color: TelegramColors.bgSidebar,
                      alignment: Alignment.center,
                      child: Icon(
                        Icons.broken_image_outlined,
                        color: TelegramColors.textMuted,
                      ),
                    ),
            ),
          );
        },
      );

  Widget _buildList(
    BuildContext context,
    String category,
    List<EchoMessage> items,
  ) =>
      ListView.separated(
        padding: const EdgeInsets.symmetric(vertical: 8),
        itemCount: items.length,
        separatorBuilder: (_, _) => const Divider(indent: 68),
        itemBuilder: (ctx, i) {
          final m = items[i];
          final path = m.attachmentPath;
          final exists =
              path != null && path.isNotEmpty && File(path).existsSync();
          if (category == 'audio' && exists) {
            return Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 4),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  Text(
                    '${m.senderName} · ${_fmtDate(m.createdAt)}',
                    style: TextStyle(
                      fontSize: 12,
                      color: TelegramColors.textSecondary,
                    ),
                  ),
                  const SizedBox(height: 4),
                  EchoAudioPlayerTile(
                    pathOrUrl: path,
                    fileName: m.attachmentName ?? '语音消息',
                    sizeBytes: m.attachmentSize,
                    foreground: TelegramColors.textPrimary,
                  ),
                ],
              ),
            );
          }
          if (category == 'links') {
            final url = _urlRegex.firstMatch(m.body)?.group(0) ?? '';
            return ListTile(
              leading: CircleAvatar(
                backgroundColor:
                    TelegramColors.accent.withValues(alpha: 0.14),
                child: Icon(Icons.link_rounded, color: TelegramColors.accent),
              ),
              title: Text(
                url.isEmpty ? m.body : url,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  color: TelegramColors.accent,
                  fontWeight: FontWeight.w500,
                ),
              ),
              subtitle: Text(
                '${m.senderName} · ${_fmtDate(m.createdAt)}',
                style: TextStyle(
                  fontSize: 12,
                  color: TelegramColors.textSecondary,
                ),
              ),
              onTap: url.isEmpty ? null : () => openExternalUrl(ctx, url),
            );
          }
          return ListTile(
            leading: CircleAvatar(
              backgroundColor: TelegramColors.accent.withValues(alpha: 0.14),
              child: Icon(
                category == 'videos'
                    ? Icons.play_arrow_rounded
                    : Icons.insert_drive_file_outlined,
                color: TelegramColors.accent,
              ),
            ),
            title: Text(
              m.attachmentName ?? '未知文件',
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: TelegramColors.textPrimary),
            ),
            subtitle: Text(
              '${m.senderName} · ${formatByteSize(m.attachmentSize)} · ${_fmtDate(m.createdAt)}',
              style: TextStyle(
                fontSize: 12,
                color: TelegramColors.textSecondary,
              ),
            ),
            onTap: !exists
                ? null
                : () {
                    if (category == 'videos') {
                      Navigator.of(ctx).push(
                        MaterialPageRoute<void>(
                          builder: (_) => EchoVideoPlayerPage(
                            pathOrUrl: path,
                            title: m.attachmentName ?? '视频',
                          ),
                        ),
                      );
                    } else {
                      openAttachmentExternal(ctx, path);
                    }
                  },
          );
        },
      );

  static String _fmtDate(int unixSecs) {
    if (unixSecs <= 0) return '';
    final dt = DateTime.fromMillisecondsSinceEpoch(unixSecs * 1000);
    return '${dt.month}/${dt.day} ${dt.hour.toString().padLeft(2, '0')}:${dt.minute.toString().padLeft(2, '0')}';
  }
}
