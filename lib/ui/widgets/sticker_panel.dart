import 'dart:io';

import 'package:flutter/material.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../theme/telegram_theme.dart';

/// 贴纸面板：不内置第三方或原创素材，只展示用户导入/收到的贴纸。
class StickerPanel extends StatefulWidget {
  const StickerPanel({
    super.key,
    required this.controller,
    required this.onSelected,
  });

  final EchoController controller;
  final ValueChanged<EchoStickerItem> onSelected;

  @override
  State<StickerPanel> createState() => _StickerPanelState();
}

class _StickerPanelState extends State<StickerPanel> {
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    widget.controller.refreshStickers();
  }

  Future<void> _import() async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      await widget.controller.pickAndImportSticker();
    } on Object catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text('$e')));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _confirmDelete(EchoStickerItem item) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('移出贴纸库？'),
        content: const Text('只从本机贴纸收藏移除，不会撤回已发送的消息。'),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: const Text('取消'),
          ),
          TextButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: const Text('移除'),
          ),
        ],
      ),
    );
    if (ok == true) await widget.controller.deleteSticker(item.sha256);
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: widget.controller,
      builder: (context, _) {
        final items = widget.controller.stickers;
        return Material(
          color: TelegramColors.bubbleIn,
          borderRadius: const BorderRadius.vertical(top: Radius.circular(18)),
          child: SizedBox(
            height: 248,
            child: Column(
              children: [
                const SizedBox(height: 6),
                Container(
                  width: 36,
                  height: 4,
                  decoration: BoxDecoration(
                    color: TelegramColors.textSecondary.withValues(alpha: 0.35),
                    borderRadius: BorderRadius.circular(2),
                  ),
                ),
                Padding(
                  padding:
                      const EdgeInsets.symmetric(horizontal: 14, vertical: 4),
                  child: Row(
                    children: [
                      Text(
                        '我的贴纸',
                        style: TextStyle(
                          fontSize: 14,
                          fontWeight: FontWeight.w600,
                          color: TelegramColors.textPrimary,
                        ),
                      ),
                      const Spacer(),
                      TextButton.icon(
                        onPressed: _busy ? null : _import,
                        icon: const Icon(Icons.add_photo_alternate_outlined,
                            size: 18),
                        label: Text(_busy ? '导入中…' : '从相册添加'),
                      ),
                    ],
                  ),
                ),
                Expanded(
                  child: items.isEmpty
                      ? Center(
                          child: Text(
                            '还没有贴纸\n点右上角从相册添加，或自动收藏好友发来的贴纸',
                            textAlign: TextAlign.center,
                            style: TextStyle(
                              fontSize: 13,
                              color: TelegramColors.textSecondary,
                            ),
                          ),
                        )
                      : GridView.builder(
                          padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
                          gridDelegate:
                              const SliverGridDelegateWithFixedCrossAxisCount(
                            crossAxisCount: 4,
                            mainAxisSpacing: 6,
                            crossAxisSpacing: 6,
                          ),
                          itemCount: items.length,
                          itemBuilder: (context, index) {
                            final item = items[index];
                            final path = item.path!;
                            return InkWell(
                              borderRadius: BorderRadius.circular(10),
                              onTap: () => widget.onSelected(item),
                              onLongPress: () => _confirmDelete(item),
                              child: Padding(
                                padding: const EdgeInsets.all(6),
                                child: Image.file(
                                  File(path),
                                  fit: BoxFit.contain,
                                  cacheWidth: 256,
                                ),
                              ),
                            );
                          },
                        ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}
