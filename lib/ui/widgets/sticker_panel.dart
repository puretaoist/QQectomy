import 'dart:io';

import 'package:flutter/material.dart';

import '../../api/echo_controller.dart';
import '../../api/echo_models.dart';
import '../../api/lottie_catalog.dart';
import '../theme/telegram_theme.dart';
import 'viewport_lottie.dart';

/// 贴纸与动态表情面板：
/// - 「动态表情」：按分类加载 Noto Lottie，发送仅传资源 ID；
/// - 「我的贴纸」：用户导入或收到的自定义静图/动图/Lottie（`.png`/`.jpg`/`.webp`/`.gif`/`.tgs`）。
class StickerPanel extends StatefulWidget {
  const StickerPanel({
    super.key,
    required this.controller,
    required this.onSelected,
    this.onSelectedBuiltinLottie,
  });

  final EchoController controller;
  final ValueChanged<EchoStickerItem> onSelected;
  final ValueChanged<BuiltinLottieEmoji>? onSelectedBuiltinLottie;

  @override
  State<StickerPanel> createState() => _StickerPanelState();
}

class _StickerPanelState extends State<StickerPanel> {
  bool _busy = false;
  int _tab = 0; // 0 = 内置动态表情, 1 = 我的贴纸
  String _category = '全部';

  @override
  void initState() {
    super.initState();
    widget.controller.attachStickerPanel();
  }

  @override
  void didUpdateWidget(covariant StickerPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      oldWidget.controller.detachStickerPanel();
      widget.controller.attachStickerPanel();
    }
  }

  @override
  void dispose() {
    widget.controller.detachStickerPanel();
    super.dispose();
  }

  Future<void> _import() async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      await widget.controller.pickAndImportSticker();
      if (mounted) setState(() => _tab = 1);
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

  Widget _tabChip(String label, int index) {
    final active = _tab == index;
    return InkWell(
      borderRadius: BorderRadius.circular(14),
      onTap: () => setState(() => _tab = index),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
        decoration: BoxDecoration(
          color: active
              ? TelegramColors.accent.withValues(alpha: 0.14)
              : Colors.transparent,
          borderRadius: BorderRadius.circular(14),
        ),
        child: Text(
          label,
          style: TextStyle(
            fontSize: 13,
            fontWeight: active ? FontWeight.w600 : FontWeight.w400,
            color: active
                ? TelegramColors.accent
                : TelegramColors.textSecondary,
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: widget.controller,
      builder: (context, _) {
        final items = widget.controller.stickers;
        final emojis = kBuiltinLottieGroups[_category]!;
        return Material(
          color: TelegramColors.bubbleIn,
          borderRadius: const BorderRadius.vertical(top: Radius.circular(18)),
          child: SizedBox(
            height: 260,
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
                      const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
                  child: Row(
                    children: [
                      if (_tab == 0)
                        DropdownButtonHideUnderline(
                          child: DropdownButton<String>(
                            value: _category,
                            elevation: 0,
                            isDense: true,
                            menuMaxHeight: 320,
                            dropdownColor: TelegramColors.bubbleIn,
                            iconEnabledColor: TelegramColors.accent,
                            style: TextStyle(
                              color: TelegramColors.accent,
                              fontSize: 13,
                              fontWeight: FontWeight.w600,
                            ),
                            items: [
                              for (final group in kBuiltinLottieGroups.keys)
                                DropdownMenuItem(
                                  value: group,
                                  child: Text(group == '全部' ? '动态表情' : group),
                                ),
                            ],
                            onChanged: (group) {
                              if (group != null) {
                                setState(() => _category = group);
                              }
                            },
                          ),
                        )
                      else
                        _tabChip('动态表情', 0),
                      const SizedBox(width: 4),
                      _tabChip('我的贴纸 (${items.length})', 1),
                      const Spacer(),
                      TextButton.icon(
                        onPressed: _busy ? null : _import,
                        icon: const Icon(Icons.add_photo_alternate_outlined,
                            size: 18),
                        label: Text(_busy ? '导入中…' : '导入'),
                      ),
                    ],
                  ),
                ),
                Expanded(
                  child: _tab == 0
                      ? GridView.builder(
                          key: ValueKey(_category),
                          padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
                          gridDelegate:
                              const SliverGridDelegateWithMaxCrossAxisExtent(
                            maxCrossAxisExtent: 80,
                            mainAxisExtent: 68,
                            mainAxisSpacing: 6,
                            crossAxisSpacing: 6,
                          ),
                          itemCount: emojis.length,
                          itemBuilder: (context, index) {
                            final emoji = emojis[index];
                            return Tooltip(
                              message: emoji.label,
                              child: InkWell(
                                borderRadius: BorderRadius.circular(12),
                                onTap: () =>
                                    widget.onSelectedBuiltinLottie?.call(emoji),
                                child: Center(
                                  child: ViewportLottie.asset(
                                    emoji.assetPath,
                                    size: 54,
                                    playOnlyOnHover: true,
                                  ),
                                ),
                              ),
                            );
                          },
                        )
                      : items.isEmpty
                          ? Center(
                              child: Text(
                                '还没有自定义贴纸\n支持导入 PNG / JPG / WebP / GIF / Lottie(.tgs/.json)',
                                textAlign: TextAlign.center,
                                style: TextStyle(
                                  fontSize: 12.5,
                                  color: TelegramColors.textSecondary,
                                ),
                              ),
                            )
                          : GridView.builder(
                              padding:
                                  const EdgeInsets.fromLTRB(10, 0, 10, 10),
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
                                final isLottie =
                                    item.mime == 'application/x-tgsticker' ||
                                        isLottieFileName(path);
                                return InkWell(
                                  borderRadius: BorderRadius.circular(10),
                                  onTap: () => widget.onSelected(item),
                                  onLongPress: () => _confirmDelete(item),
                                  child: Padding(
                                    padding: const EdgeInsets.all(6),
                                    child: isLottie
                                        ? Center(
                                            child: ViewportLottie.file(
                                              path,
                                              size: 54,
                                              playOnlyOnHover: true,
                                            ),
                                          )
                                        : Image.file(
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
