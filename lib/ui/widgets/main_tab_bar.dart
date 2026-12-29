import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/physics.dart' show SpringDescription, SpringSimulation;

import '../theme/telegram_theme.dart';
import 'glass_surface.dart';
import 'telegram_avatar.dart';

/// Telegram 13 悬浮毛玻璃 4 槽底栏：
/// 按压微放大（1→1.019）+ 长按 350ms 弹簧拖选 4 槽（SpringSimulation）+ 图标缩放形变 + 弹入角标。
class MainTabBar extends StatefulWidget {
  const MainTabBar({
    super.key,
    required this.index,
    required this.unreadTotal,
    required this.selfName,
    required this.selfAvatarPath,
    required this.avatarCorners,
    required this.onSelect,
  });

  static const double wrapperHeight = 72;
  static const double capsuleInset = 7.666;
  static const double maxWidth = 344;
  static const double radius = 28;
  static const List<String> _labels = <String>['聊天', '联系人', '设置', '我的'];

  final int index;
  final int unreadTotal;
  final String selfName;
  final String? selfAvatarPath;
  final double avatarCorners;
  final ValueChanged<int> onSelect;

  @override
  State<MainTabBar> createState() => _MainTabBarState();
}

class _MainTabBarState extends State<MainTabBar>
    with TickerProviderStateMixin {
  static final SpringDescription _spring = SpringDescription(
    mass: 1,
    stiffness: 1500,
    damping: 0.6 * 2 * math.sqrt(1500),
  );

  late final AnimationController _pressCtrl = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 360),
  );
  late final AnimationController _dragX = AnimationController.unbounded(
    vsync: this,
  );

  Timer? _longPressTimer;
  int? _dragIndex;
  bool _dragging = false;
  double _tabW = 76;

  @override
  void dispose() {
    _longPressTimer?.cancel();
    _pressCtrl.dispose();
    _dragX.dispose();
    super.dispose();
  }

  double _centerFor(int i) => (i + 0.5) * _tabW;

  int _indexAtLocalDx(double dx) {
    final innerDx = dx - MainTabBar.capsuleInset - 4;
    return (innerDx / _tabW).floor().clamp(0, 3);
  }

  void _onDown(PointerDownEvent e) {
    _pressCtrl.forward();
    _longPressTimer?.cancel();
    _longPressTimer = Timer(const Duration(milliseconds: 350), () {
      if (!mounted) return;
      final idx = _indexAtLocalDx(e.localPosition.dx);
      _dragX.value = _centerFor(idx);
      setState(() {
        _dragging = true;
        _dragIndex = idx;
      });
    });
  }

  void _onMove(PointerMoveEvent e) {
    if (!_dragging) return;
    final innerDx = (e.localPosition.dx - MainTabBar.capsuleInset - 4).clamp(
      _tabW * 0.5,
      _tabW * 3.5,
    );
    _dragX.value = innerDx;
    final idx = _indexAtLocalDx(e.localPosition.dx);
    if (idx != _dragIndex) setState(() => _dragIndex = idx);
  }

  void _onUp(PointerUpEvent _) {
    _longPressTimer?.cancel();
    _pressCtrl.reverse();
    if (_dragging) {
      final target = _dragIndex ?? widget.index;
      _dragX.animateWith(
        SpringSimulation(_spring, _dragX.value, _centerFor(target), 0),
      );
      setState(() {
        _dragging = false;
        _dragIndex = null;
      });
      widget.onSelect(target);
    }
  }

  void _onCancel(PointerCancelEvent _) {
    _longPressTimer?.cancel();
    _pressCtrl.reverse();
    if (_dragging) {
      setState(() {
        _dragging = false;
        _dragIndex = null;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final activeIdx = _dragIndex ?? widget.index;
    return LayoutBuilder(
      builder: (ctx, constraints) {
        final availW = constraints.maxWidth.isFinite
            ? constraints.maxWidth
            : MediaQuery.sizeOf(ctx).width;
        final minW = availW < 280.0 ? availW : 280.0;
        final maxW = availW < MainTabBar.maxWidth ? availW : MainTabBar.maxWidth;
        final barW = (availW - 24).clamp(minW, maxW);
        final innerW = barW - MainTabBar.capsuleInset * 2 - 8;
        _tabW = innerW / 4;

        return Listener(
          onPointerDown: _onDown,
          onPointerMove: _onMove,
          onPointerUp: _onUp,
          onPointerCancel: _onCancel,
          child: AnimatedBuilder(
            animation: _pressCtrl,
            builder: (_, child) {
              final t = Curves.easeOutQuint.transform(_pressCtrl.value);
              return Transform.scale(scale: 1 + 0.019 * t, child: child);
            },
            child: SizedBox(
              width: barW,
              height: MainTabBar.wrapperHeight,
              child: Padding(
                padding: const EdgeInsets.all(MainTabBar.capsuleInset),
                child: GlassSurface.capsule(
                  radius: MainTabBar.radius,
                  padding: const EdgeInsets.all(4),
                  child: Stack(
                    children: <Widget>[
                      // 选中高亮胶囊底板：拖动时跟手弹簧，点按时 320ms easeOutQuint 滑移
                      if (_dragging)
                        AnimatedBuilder(
                          animation: _dragX,
                          builder: (ctx, child) => Positioned(
                            left: _dragX.value - _tabW / 2,
                            top: 0,
                            bottom: 0,
                            width: _tabW,
                            child: _pillHighlight(),
                          ),
                        )
                      else
                        AnimatedPositioned(
                          duration: const Duration(milliseconds: 320),
                          curve: Curves.easeOutQuint,
                          left: activeIdx * _tabW,
                          top: 0,
                          bottom: 0,
                          width: _tabW,
                          child: _pillHighlight(),
                        ),
                      Row(
                        children: <Widget>[
                          for (int i = 0; i < 4; i++)
                            Expanded(
                              child: _GlassTabButton(
                                index: i,
                                label: MainTabBar._labels[i],
                                selected: i == activeIdx,
                                unreadTotal: i == 0 ? widget.unreadTotal : 0,
                                selfName: widget.selfName,
                                selfAvatarPath: widget.selfAvatarPath,
                                avatarCorners: widget.avatarCorners,
                                onTap: () => widget.onSelect(i),
                              ),
                            ),
                        ],
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        );
      },
    );
  }

  Widget _pillHighlight() => DecoratedBox(
    decoration: BoxDecoration(
      color: TelegramColors.glassTabSelected.withValues(alpha: 0.09),
      borderRadius: BorderRadius.circular(MainTabBar.radius - 4),
    ),
  );
}

class _GlassTabButton extends StatelessWidget {
  const _GlassTabButton({
    required this.index,
    required this.label,
    required this.selected,
    required this.unreadTotal,
    required this.selfName,
    required this.selfAvatarPath,
    required this.avatarCorners,
    required this.onTap,
  });

  final int index;
  final String label;
  final bool selected;
  final int unreadTotal;
  final String selfName;
  final String? selfAvatarPath;
  final double avatarCorners;
  final VoidCallback onTap;

  static const List<(IconData, IconData)> _icons = <(IconData, IconData)>[
    (Icons.chat_bubble_outline, Icons.chat_bubble),
    (Icons.people_outline, Icons.people),
    (Icons.settings_outlined, Icons.settings),
  ];

  @override
  Widget build(BuildContext context) {
    final fg = selected
        ? TelegramColors.glassTabSelectedText
        : TelegramColors.glassTabUnselected;
    final glyphColor = selected
        ? TelegramColors.glassTabSelected
        : TelegramColors.glassTabUnselected;

    Widget glyph;
    if (index < 3) {
      final (outlined, filled) = _icons[index];
      glyph = AnimatedSwitcher(
        duration: const Duration(milliseconds: 280),
        switchInCurve: Curves.easeOutCubic,
        switchOutCurve: Curves.easeInCubic,
        transitionBuilder: (child, anim) => FadeTransition(
          opacity: anim,
          child: ScaleTransition(
            scale: Tween<double>(begin: 0.82, end: 1.0).animate(anim),
            child: child,
          ),
        ),
        child: Icon(
          selected ? filled : outlined,
          key: ValueKey<bool>(selected),
          size: 23,
          color: glyphColor,
        ),
      );
    } else {
      // 对齐 TG 第 4 槽 22×22 头像（无粗边圈）
      glyph = ClipRRect(
        borderRadius: BorderRadius.circular(11),
        child: TelegramAvatar(
          name: selfName,
          size: 22,
          corners: avatarCorners,
          imagePath: selfAvatarPath,
        ),
      );
    }

    if (unreadTotal > 0) {
      glyph = Stack(
        clipBehavior: Clip.none,
        children: <Widget>[
          glyph,
          Positioned(
            right: -9,
            top: -4,
            child: TweenAnimationBuilder<double>(
              tween: Tween<double>(begin: 0.6, end: 1.0),
              duration: const Duration(milliseconds: 360),
              curve: Curves.easeOutQuint,
              builder: (_, s, child) => Transform.scale(scale: s, child: child),
              child: Container(
                constraints: const BoxConstraints(minWidth: 16),
                height: 16,
                padding: const EdgeInsets.symmetric(horizontal: 4),
                decoration: BoxDecoration(
                  color: TelegramColors.badge,
                  borderRadius: BorderRadius.circular(8),
                ),
                alignment: Alignment.center,
                child: Text(
                  unreadTotal > 99 ? '99+' : '$unreadTotal',
                  style: const TextStyle(
                    fontSize: 9.5,
                    fontWeight: FontWeight.w700,
                    color: Colors.white,
                  ),
                ),
              ),
            ),
          ),
        ],
      );
    }

    return InkWell(
      onTap: onTap,
      onLongPress: () {}, // 让出长按给外层弹簧拖选
      borderRadius: BorderRadius.circular(24),
      child: Column(
        mainAxisAlignment: MainAxisAlignment.center,
        children: <Widget>[
          glyph,
          const SizedBox(height: 1.5),
          Text(
            label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontSize: 11,
              fontWeight: selected ? FontWeight.w700 : FontWeight.w500,
              color: fg,
            ),
          ),
        ],
      ),
    );
  }
}
