/// Telegram 气泡旁毛玻璃浮层菜单（单击气泡弹出，200dp 宽、12dp 圆角、200ms 弹性展开）。
library;

import 'dart:async';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';

class TgPopupAction {
  const TgPopupAction({
    required this.icon,
    required this.label,
    required this.onTap,
    this.danger = false,
  });

  final IconData icon;
  final String label;
  final VoidCallback onTap;
  final bool danger;
}

Future<void> showMessageActionPopup(
  BuildContext context, {
  required Rect anchor,
  required bool outgoing,
  required List<TgPopupAction> items,
}) {
  final overlay = Overlay.of(context);
  final screenSize = MediaQuery.sizeOf(context);
  final completer = Completer<void>();
  late OverlayEntry entry;
  var removed = false;

  void close() {
    if (removed) return;
    removed = true;
    entry.remove();
    if (!completer.isCompleted) completer.complete();
  }

  entry = OverlayEntry(
    builder: (_) => _MessageActionPopup(
      anchor: anchor,
      outgoing: outgoing,
      items: items,
      screenSize: screenSize,
      onClosed: close,
    ),
  );
  overlay.insert(entry);
  return completer.future;
}

class _MessageActionPopup extends StatefulWidget {
  const _MessageActionPopup({
    required this.anchor,
    required this.outgoing,
    required this.items,
    required this.screenSize,
    required this.onClosed,
  });

  final Rect anchor;
  final bool outgoing;
  final List<TgPopupAction> items;
  final Size screenSize;
  final VoidCallback onClosed;

  @override
  State<_MessageActionPopup> createState() => _MessageActionPopupState();
}

class _MessageActionPopupState extends State<_MessageActionPopup>
    with SingleTickerProviderStateMixin {
  static const double _width = 204;
  static const double _itemH = 46;
  static const double _radius = 12;

  late final AnimationController _ctrl = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 190),
  )..forward();

  bool _closing = false;

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  void _close([VoidCallback? then]) {
    if (_closing) return;
    _closing = true;
    _ctrl.reverse().whenComplete(() {
      widget.onClosed();
      then?.call();
    });
  }

  @override
  Widget build(BuildContext context) {
    final screen = widget.screenSize;
    final menuH = widget.items.length * _itemH + 8;
    final rawLeft = widget.outgoing
        ? widget.anchor.right - _width
        : widget.anchor.left;
    final left = rawLeft.clamp(10.0, (screen.width - _width - 10).clamp(10.0, double.infinity));
    final preferBelow = widget.anchor.bottom + 8 + menuH < screen.height - 16;
    final rawTop = preferBelow
        ? widget.anchor.bottom + 6
        : widget.anchor.top - menuH - 6;
    final top = rawTop.clamp(16.0, (screen.height - menuH - 16).clamp(16.0, double.infinity));

    final curve = CurvedAnimation(parent: _ctrl, curve: Curves.easeOutCubic);

    return Stack(
      children: <Widget>[
        Positioned.fill(
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: _close,
            child: FadeTransition(
              opacity: _ctrl,
              child: ColoredBox(color: Colors.black.withValues(alpha: 0.20)),
            ),
          ),
        ),
        Positioned(
          left: left,
          top: top,
          width: _width,
          child: FadeTransition(
            opacity: curve,
            child: ScaleTransition(
              scale: Tween<double>(begin: 0.88, end: 1.0).animate(curve),
              alignment: widget.outgoing
                  ? (preferBelow ? Alignment.topRight : Alignment.bottomRight)
                  : (preferBelow ? Alignment.topLeft : Alignment.bottomLeft),
              child: DecoratedBox(
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(_radius),
                  boxShadow: <BoxShadow>[
                    BoxShadow(
                      color: Colors.black.withValues(
                        alpha: TelegramColors.isDark ? 0.42 : 0.18,
                      ),
                      blurRadius: 18,
                      offset: const Offset(0, 6),
                    ),
                  ],
                ),
                child: ClipRRect(
                  borderRadius: BorderRadius.circular(_radius),
                  child: BackdropFilter(
                    filter: ui.ImageFilter.blur(sigmaX: 20, sigmaY: 20),
                    child: Material(
                      color: TelegramColors.bgSidebar.withValues(alpha: 0.92),
                      child: Padding(
                        padding: const EdgeInsets.symmetric(vertical: 4),
                        child: Column(
                          mainAxisSize: MainAxisSize.min,
                          children: <Widget>[
                            for (int i = 0; i < widget.items.length; i++) ...<Widget>[
                              if (i > 0 && widget.items[i].danger)
                                Divider(height: 1, color: TelegramColors.divider),
                              InkWell(
                                onTap: () => _close(widget.items[i].onTap),
                                child: SizedBox(
                                  height: _itemH,
                                  child: Padding(
                                    padding: const EdgeInsets.symmetric(
                                      horizontal: 14,
                                    ),
                                    child: Row(
                                      children: <Widget>[
                                        Icon(
                                          widget.items[i].icon,
                                          size: 20,
                                          color: widget.items[i].danger
                                              ? TelegramColors.danger
                                              : TelegramColors.textSecondary,
                                        ),
                                        const SizedBox(width: 12),
                                        Expanded(
                                          child: Text(
                                            widget.items[i].label,
                                            maxLines: 1,
                                            overflow: TextOverflow.ellipsis,
                                            style: TextStyle(
                                              fontSize: 15,
                                              color: widget.items[i].danger
                                                  ? TelegramColors.danger
                                                  : TelegramColors.textPrimary,
                                            ),
                                          ),
                                        ),
                                      ],
                                    ),
                                  ),
                                ),
                              ),
                            ],
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}
