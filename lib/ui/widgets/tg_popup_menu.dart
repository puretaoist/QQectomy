/// Telegram `ActionBarPopupWindow` 风格统一毛玻璃浮窗菜单：
/// - 复用 `GlassSurface.chatTop` 真 `BackdropFilter` 模糊 + 饱和度滤镜（无描边、无阴影）
/// - 自动根据锚点 `Rect` 对齐左右与上下翻转、防视口裁切，190ms `easeOutCubic` 弹性展开
/// - 同时支持普通操作项、勾选态（`checked`）、危险项、分隔线与顶部附加条（如快捷表情）
library;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';
import 'glass_surface.dart';

class TgPopupMenuItem {
  const TgPopupMenuItem({
    required this.label,
    required this.onTap,
    this.icon,
    this.checked,
    this.danger = false,
    this.dividerBefore = false,
  });

  final String label;
  final VoidCallback onTap;
  final IconData? icon;

  /// 非空时渲染为可勾选项（对齐 Telegram `ActionBarMenuSubItem` 勾选态）。
  final bool? checked;
  final bool danger;
  final bool dividerBefore;
}

/// 在指定锚点 `Rect` 旁弹出 Telegram 毛玻璃浮窗菜单。
Future<void> showTgPopupMenu(
  BuildContext context, {
  required Rect anchor,
  required List<TgPopupMenuItem> items,
  bool alignRight = true,
  double width = 212,
  Widget? header,
  double headerWidth = 240,
  double headerHeight = 46,
  double barrierAlpha = 0.14,
}) {
  if (items.isEmpty) return Future<void>.value();
  final screenSize = MediaQuery.sizeOf(context);
  return Navigator.of(context, rootNavigator: true).push<void>(
    PageRouteBuilder<void>(
      opaque: false,
      barrierDismissible: false,
      transitionDuration: Duration.zero,
      reverseTransitionDuration: Duration.zero,
      pageBuilder: (routeCtx, _, _) => _TgPopupMenuOverlay(
        anchor: anchor,
        items: items,
        alignRight: alignRight,
        width: width,
        header: header,
        headerWidth: headerWidth,
        headerHeight: headerHeight,
        barrierAlpha: barrierAlpha,
        screenSize: screenSize,
        onClosed: () {
          if (Navigator.of(routeCtx).canPop()) {
            Navigator.of(routeCtx).pop();
          }
        },
      ),
    ),
  );
}

/// 锚定在按钮上的 Telegram 毛玻璃弹出菜单按钮（替代原生不透明 `PopupMenuButton`）。
class TgPopupMenuButton extends StatelessWidget {
  const TgPopupMenuButton({
    super.key,
    required this.icon,
    required this.itemBuilder,
    this.tooltip,
    this.width = 212,
    this.alignRight = true,
    this.size = 46,
  });

  final Widget icon;
  final List<TgPopupMenuItem> Function(BuildContext context) itemBuilder;
  final String? tooltip;
  final double width;
  final bool alignRight;
  final double size;

  void _open(BuildContext btnCtx) {
    final box = btnCtx.findRenderObject() as RenderBox?;
    if (box == null || !box.hasSize) return;
    final anchor = box.localToGlobal(Offset.zero) & box.size;
    final items = itemBuilder(btnCtx);
    showTgPopupMenu(
      btnCtx,
      anchor: anchor,
      items: items,
      alignRight: alignRight,
      width: width,
    );
  }

  @override
  Widget build(BuildContext context) {
    final button = Builder(
      builder: (btnCtx) => Material(
        color: Colors.transparent,
        child: InkWell(
          onTap: () => _open(btnCtx),
          customBorder: const CircleBorder(),
          child: SizedBox(
            width: size,
            height: size,
            child: Center(child: icon),
          ),
        ),
      ),
    );
    if (tooltip == null || tooltip!.isEmpty) return button;
    return Tooltip(message: tooltip!, child: button);
  }
}

class _TgPopupMenuOverlay extends StatefulWidget {
  const _TgPopupMenuOverlay({
    required this.anchor,
    required this.items,
    required this.alignRight,
    required this.width,
    required this.header,
    required this.headerWidth,
    required this.headerHeight,
    required this.barrierAlpha,
    required this.screenSize,
    required this.onClosed,
  });

  final Rect anchor;
  final List<TgPopupMenuItem> items;
  final bool alignRight;
  final double width;
  final Widget? header;
  final double headerWidth;
  final double headerHeight;
  final double barrierAlpha;
  final Size screenSize;
  final VoidCallback onClosed;

  @override
  State<_TgPopupMenuOverlay> createState() => _TgPopupMenuOverlayState();
}

class _TgPopupMenuOverlayState extends State<_TgPopupMenuOverlay>
    with SingleTickerProviderStateMixin {
  static const double _itemH = 44;
  static const double _radius = 14;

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
    if (_closing || !mounted) return;
    _closing = true;
    _ctrl.reverse().whenComplete(() {
      if (!mounted) return;
      widget.onClosed();
      then?.call();
    });
  }

  @override
  Widget build(BuildContext context) {
    final screen = widget.screenSize;
    final hasHeader = widget.header != null;
    final headerSlotH = hasHeader ? widget.headerHeight + 6 : 0.0;
    final dividerCount = widget.items
        .asMap()
        .entries
        .where((e) => e.key > 0 && (e.value.dividerBefore || e.value.danger))
        .length;
    final menuH = widget.items.length * _itemH + dividerCount + 10;
    final totalH = menuH + headerSlotH;

    final rawLeft = widget.alignRight
        ? widget.anchor.right - widget.width
        : widget.anchor.left;
    final left = rawLeft.clamp(
      10.0,
      (screen.width - widget.width - 10).clamp(10.0, double.infinity),
    );
    final preferBelow = widget.anchor.bottom + 8 + totalH < screen.height - 16;
    final rawTop = preferBelow
        ? widget.anchor.bottom + 6
        : widget.anchor.top - totalH - 6;
    final top = rawTop.clamp(
      16.0,
      (screen.height - totalH - 16).clamp(16.0, double.infinity),
    );
    final headerLeft = (widget.alignRight
            ? widget.anchor.right - widget.headerWidth
            : widget.anchor.left)
        .clamp(
      10.0,
      (screen.width - widget.headerWidth - 10).clamp(10.0, double.infinity),
    );

    final curve = CurvedAnimation(parent: _ctrl, curve: Curves.easeOutCubic);

    return Stack(
      children: <Widget>[
        Positioned.fill(
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: _close,
            child: FadeTransition(
              opacity: _ctrl,
              child: ColoredBox(
                color: Colors.black.withValues(alpha: widget.barrierAlpha),
              ),
            ),
          ),
        ),
        if (hasHeader)
          Positioned(
            left: headerLeft,
            top: top,
            child: FadeTransition(
              opacity: curve,
              child: ScaleTransition(
                scale: Tween<double>(begin: 0.86, end: 1.0).animate(curve),
                child: widget.header!,
              ),
            ),
          ),
        Positioned(
          left: left,
          top: top + headerSlotH,
          width: widget.width,
          child: FadeTransition(
            opacity: curve,
            child: ScaleTransition(
              scale: Tween<double>(begin: 0.88, end: 1.0).animate(curve),
              alignment: widget.alignRight
                  ? (preferBelow ? Alignment.topRight : Alignment.bottomRight)
                  : (preferBelow ? Alignment.topLeft : Alignment.bottomLeft),
              child: GlassSurface.popup(
                radius: _radius,
                padding: const EdgeInsets.symmetric(vertical: 5),
                child: Material(
                  color: Colors.transparent,
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      for (int i = 0; i < widget.items.length; i++) ...<Widget>[
                        if (i > 0 &&
                            (widget.items[i].dividerBefore ||
                                (widget.items[i].danger &&
                                    !widget.items[i - 1].danger)))
                          const Divider(),
                        _buildRow(widget.items[i]),
                      ],
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildRow(TgPopupMenuItem item) {
    final isChecked = item.checked == true;
    final hasLeading = item.icon != null || item.checked != null;
    final iconColor = item.danger
        ? TelegramColors.danger
        : isChecked
            ? TelegramColors.accent
            : TelegramColors.textSecondary;
    final labelColor = item.danger
        ? TelegramColors.danger
        : TelegramColors.textPrimary;

    return InkWell(
      onTap: () => _close(item.onTap),
      child: SizedBox(
        height: _itemH,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14),
          child: Row(
            children: <Widget>[
              if (hasLeading) ...<Widget>[
                SizedBox(
                  width: 22,
                  child: item.icon != null
                      ? Icon(item.icon, size: 20, color: iconColor)
                      : isChecked
                          ? Icon(
                              Icons.check_rounded,
                              size: 20,
                              color: TelegramColors.accent,
                            )
                          : const SizedBox.shrink(),
                ),
                const SizedBox(width: 11),
              ],
              Expanded(
                child: Text(
                  item.label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 15,
                    fontWeight: isChecked ? FontWeight.w600 : FontWeight.w400,
                    color: labelColor,
                  ),
                ),
              ),
              if (item.icon != null && isChecked) ...<Widget>[
                const SizedBox(width: 8),
                Icon(
                  Icons.check_rounded,
                  size: 18,
                  color: TelegramColors.accent,
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}
