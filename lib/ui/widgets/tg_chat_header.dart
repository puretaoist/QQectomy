/// Telegram 13 悬浮三胶囊毛玻璃聊天顶栏（返回胶囊 / 自动测宽标题胶囊 / 右侧胶囊），
/// 搜索时中间胶囊 320ms `easeOutQuint` 原地拉宽变形为透明搜索输入，不跳页、不叠双顶栏。
///
/// 参数对齐 Telegram Android ActionBar.setupGlass：
/// 可见块高 46dp、圆角 23dp、四周离屏 6dp，总高 58dp。
library;

import 'dart:math' as math;
import 'dart:ui' show lerpDouble;

import 'package:flutter/material.dart';

import '../../api/echo_models.dart';
import '../theme/telegram_theme.dart';
import 'glass_surface.dart';
import 'telegram_avatar.dart';
import 'telegram_list_item.dart';

class TgChatHeader extends StatelessWidget {
  const TgChatHeader({
    super.key,
    required this.title,
    required this.subtitle,
    required this.isGroup,
    required this.avatarCorners,
    required this.currentRoute,
    this.isBot = false,
    this.avatarPath,
    this.onBack,
    this.onSelectRoute,
    this.onStartSearch,
    this.onExitSearch,
    this.onShowInfo,
    this.searching = false,
    this.searchController,
    this.searchFocus,
    this.onSearchChanged,
    this.onSearchSubmitted,
    this.searchMatchLabel,
  });

  static const double totalHeight = 58.0; // 6 + 46 + 6
  static const double _p = 6.0;
  static const double _s = 46.0;
  static const double _radius = 23.0;
  static const double _avatar = 34.0;

  final String title;
  final String subtitle;
  final bool isGroup;
  final bool isBot;
  final double avatarCorners;
  final String? avatarPath;
  final RoutePreference currentRoute;
  final VoidCallback? onBack;
  final ValueChanged<RoutePreference>? onSelectRoute;
  final VoidCallback? onStartSearch;
  final VoidCallback? onExitSearch;
  final VoidCallback? onShowInfo;
  final bool searching;
  final TextEditingController? searchController;
  final FocusNode? searchFocus;
  final ValueChanged<String>? onSearchChanged;
  final ValueChanged<String>? onSearchSubmitted;
  final String? searchMatchLabel;

  @override
  Widget build(BuildContext context) {
    final titleStyle = TextStyle(
      color: TelegramColors.textPrimary,
      fontSize: 17,
      height: 1.15,
      fontWeight: FontWeight.w600,
    );
    final subStyle = TextStyle(
      color: TelegramColors.glassIcon,
      fontSize: 13,
      height: 1.15,
    );

    final hasLeft = onBack != null || searching;
    final rightPodW = onStartSearch != null ? _s * 2 : _s;

    return SizedBox(
      height: totalHeight,
      child: LayoutBuilder(
        builder: (ctx, c) {
          final maxW = c.maxWidth;
          final leftBound = hasLeft ? _p + _s + _p : _p;
          final rightBound = math.max(leftBound, maxW - _p - rightPodW - _p);
          final availW = math.max(0.0, rightBound - leftBound);
          // 对齐 Telegram ActionBar.java (searchFactor 0→1)：搜索态右侧菜单胶囊归零，
          // 中间搜索胶囊平滑扩展铺满至右边界（仅留 6dp 边距），不再浪费右侧 104dp 空间。
          final searchW = math.max(availW, maxW - leftBound - _p);
          final textW = math.max(
            _measure(ctx, title, titleStyle) + (isBot ? 38 : 0),
            _measure(ctx, subtitle, subStyle),
          );
          final naturalW = math.min(
            availW,
            math.max(_s, _p + _avatar + 9 + textW + 16),
          );
          final normalMidLeft = leftBound + (availW - naturalW) / 2;

          return TweenAnimationBuilder<double>(
            tween: Tween<double>(begin: 0, end: searching ? 1 : 0),
            duration: const Duration(milliseconds: 320),
            curve: Curves.easeOutQuint,
            builder: (ctx, raw, _) {
              final t = raw.clamp(0.0, 1.0);
              final o = 1.0 - t;
              final midW = lerpDouble(naturalW, searchW, t)!;
              final midLeft = lerpDouble(normalMidLeft, leftBound, t)!;

              return Stack(
                clipBehavior: Clip.none,
                children: <Widget>[
                  if (hasLeft)
                    Positioned(
                      left: _p,
                      top: _p,
                      width: _s,
                      height: _s,
                      child: GlassSurface.chatTop(
                        radius: _radius,
                        padding: EdgeInsets.zero,
                        child: _PodButton(
                          tooltip: searching ? '退出搜索' : '返回',
                          onTap: searching ? onExitSearch : onBack,
                          child: CustomPaint(
                            size: const Size(24, 24),
                            painter: _GlassIconPainter(
                              glyph: _GlassGlyph.back,
                              color: TelegramColors.glassIcon,
                            ),
                          ),
                        ),
                      ),
                    ),

                  // 中间自适应玻璃胶囊：常态头像+标题，搜索态原地拉宽变形为搜索框
                  Positioned(
                    left: midLeft,
                    top: _p,
                    width: math.max(0.0, midW),
                    height: _s,
                    child: GlassSurface.chatTop(
                      radius: _radius,
                      padding: EdgeInsets.zero,
                      child: ClipRRect(
                        borderRadius: BorderRadius.circular(_radius),
                        child: Stack(
                          children: <Widget>[
                            if (o > 0.01)
                              Positioned.fill(
                                child: IgnorePointer(
                                  ignoring: searching,
                                  child: Opacity(
                                    opacity: o,
                                    child: Material(
                                      color: Colors.transparent,
                                      child: InkWell(
                                        onTap: onShowInfo,
                                        borderRadius: BorderRadius.circular(
                                          _radius,
                                        ),
                                        child: Padding(
                                          padding: const EdgeInsets.only(
                                            left: _p,
                                            right: 14,
                                          ),
                                          child: Row(
                                            children: <Widget>[
                                              TelegramAvatar(
                                                name: title,
                                                size: _avatar,
                                                corners: avatarCorners,
                                                isGroup: isGroup,
                                                imagePath: avatarPath,
                                              ),
                                              const SizedBox(width: 9),
                                              Expanded(
                                                child: Column(
                                                  mainAxisAlignment:
                                                      MainAxisAlignment.center,
                                                  crossAxisAlignment:
                                                      CrossAxisAlignment.start,
                                                  children: <Widget>[
                                                    Row(
                                                      mainAxisSize:
                                                          MainAxisSize.min,
                                                      children: <Widget>[
                                                        Flexible(
                                                          child: Text(
                                                            title,
                                                            maxLines: 1,
                                                            overflow:
                                                                TextOverflow
                                                                    .ellipsis,
                                                            style: titleStyle,
                                                          ),
                                                        ),
                                                        if (isBot) ...<Widget>[
                                                          const SizedBox(
                                                            width: 5,
                                                          ),
                                                          const TgBotBadge(
                                                            compact: true,
                                                          ),
                                                        ],
                                                      ],
                                                    ),
                                                    if (subtitle.isNotEmpty) ...[
                                                      const SizedBox(height: 1),
                                                      Text(
                                                        subtitle,
                                                        maxLines: 1,
                                                        overflow: TextOverflow.ellipsis,
                                                        style: subStyle,
                                                      ),
                                                    ],
                                                  ],
                                                ),
                                              ),
                                            ],
                                          ),
                                        ),
                                      ),
                                    ),
                                  ),
                                ),
                              ),
                            if ((searching || t > 0.01) &&
                                searchController != null &&
                                searchFocus != null &&
                                searchW > 80)
                              Positioned.fill(
                                child: IgnorePointer(
                                  ignoring: !searching,
                                  child: Opacity(
                                    opacity: t,
                                    child: Row(
                                      children: <Widget>[
                                        const SizedBox(width: 14),
                                        Expanded(
                                          child: TextField(
                                            controller: searchController,
                                            focusNode: searchFocus,
                                            textInputAction:
                                                TextInputAction.search,
                                            cursorColor: TelegramColors.accent,
                                            cursorWidth: 1.5,
                                            style: TextStyle(
                                              color: TelegramColors.textPrimary,
                                              fontSize: 16,
                                            ),
                                            decoration: InputDecoration(
                                              filled: false,
                                              isDense: true,
                                              border: InputBorder.none,
                                              hintText: '搜索聊天记录…',
                                              hintStyle: TextStyle(
                                                color: TelegramColors.textMuted,
                                                fontSize: 16,
                                              ),
                                              contentPadding: EdgeInsets.zero,
                                            ),
                                            onChanged: onSearchChanged,
                                            onSubmitted: onSearchSubmitted,
                                          ),
                                        ),
                                        if (searchMatchLabel != null)
                                          Padding(
                                            padding: const EdgeInsets.only(
                                              right: 4,
                                            ),
                                            child: Text(
                                              searchMatchLabel!,
                                              style: TextStyle(
                                                fontSize: 12,
                                                color:
                                                    TelegramColors.glassIcon,
                                              ),
                                            ),
                                          ),
                                        IconButton(
                                          tooltip: '清空或退出搜索',
                                          iconSize: 18,
                                          padding: EdgeInsets.zero,
                                          constraints:
                                              const BoxConstraints.tightFor(
                                                width: 36,
                                                height: 36,
                                              ),
                                          onPressed: () {
                                            if (searchController!.text.isNotEmpty) {
                                              searchController!.clear();
                                              onSearchChanged?.call('');
                                              searchFocus!.requestFocus();
                                            } else {
                                              onExitSearch?.call();
                                            }
                                          },
                                          icon: Icon(
                                            Icons.close_rounded,
                                            color: TelegramColors.glassIcon,
                                            size: 20,
                                          ),
                                        ),
                                        const SizedBox(width: 4),
                                      ],
                                    ),
                                  ),
                                ),
                              ),
                          ],
                        ),
                      ),
                    ),
                  ),

                  // 右侧胶囊：搜索 + 更多（搜索态随 t 淡出）
                  Positioned(
                    right: _p,
                    top: _p,
                    width: rightPodW,
                    height: _s,
                    child: IgnorePointer(
                      ignoring: searching,
                      child: Opacity(
                        opacity: o,
                        child: GlassSurface.chatTop(
                          radius: _radius,
                          padding: EdgeInsets.zero,
                          child: Row(
                            children: <Widget>[
                              if (onStartSearch != null)
                                SizedBox(
                                  width: _s,
                                  height: _s,
                                  child: _PodButton(
                                    tooltip: '搜索聊天记录',
                                    onTap: onStartSearch,
                                    child: CustomPaint(
                                      size: const Size(24, 24),
                                      painter: _GlassIconPainter(
                                        glyph: _GlassGlyph.search,
                                        color: TelegramColors.glassIcon,
                                      ),
                                    ),
                                  ),
                                ),
                              SizedBox(
                                width: _s,
                                height: _s,
                                child: PopupMenuButton<String>(
                                  tooltip: '更多与通道切换',
                                  padding: EdgeInsets.zero,
                                  // 注意：PopupMenuButton.constraints 约束的是弹出菜单本身而非按钮；
                                  // 按钮尺寸须通过 style/SizedBox 控制，避免菜单被压成 46×46 裁切溢出。
                                  style: IconButton.styleFrom(
                                    fixedSize: const Size(_s, _s),
                                    minimumSize: const Size(_s, _s),
                                    tapTargetSize:
                                        MaterialTapTargetSize.shrinkWrap,
                                  ),
                                  offset: const Offset(0, 6),
                                  position: PopupMenuPosition.under,
                                  icon: Icon(
                                    Icons.more_vert_rounded,
                                    color: TelegramColors.glassIcon,
                                    size: 22,
                                  ),
                                  onSelected: (v) {
                                    switch (v) {
                                      case 'search':
                                        onStartSearch?.call();
                                      case 'info':
                                        onShowInfo?.call();
                                      default:
                                        if (v.startsWith('route:')) {
                                          onSelectRoute?.call(
                                            RoutePreference.fromWire(
                                              v.substring(6),
                                            ),
                                          );
                                        }
                                    }
                                  },
                                  itemBuilder: (_) => <PopupMenuEntry<String>>[
                                    if (onStartSearch != null)
                                      const PopupMenuItem<String>(
                                        value: 'search',
                                        child: Row(
                                          children: <Widget>[
                                            Icon(
                                              Icons.search_rounded,
                                              size: 19,
                                            ),
                                            SizedBox(width: 10),
                                            Text('搜索聊天记录'),
                                          ],
                                        ),
                                      ),
                                    if (onShowInfo != null)
                                      const PopupMenuItem<String>(
                                        value: 'info',
                                        child: Row(
                                          children: <Widget>[
                                            Icon(
                                              Icons.info_outline_rounded,
                                              size: 19,
                                            ),
                                            SizedBox(width: 10),
                                            Text('会话与加密信息'),
                                          ],
                                        ),
                                      ),
                                    const PopupMenuDivider(),
                                    for (final r in RoutePreference.values)
                                      CheckedPopupMenuItem<String>(
                                        value: 'route:${r.wire}',
                                        checked: r == currentRoute,
                                        child: Text('通道：${r.label}'),
                                      ),
                                  ],
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),
                  ),
                ],
              );
            },
          );
        },
      ),
    );
  }

  double _measure(BuildContext context, String text, TextStyle style) {
    final tp = TextPainter(
      text: TextSpan(text: text, style: style),
      maxLines: 1,
      textDirection: TextDirection.ltr,
      textScaler: MediaQuery.textScalerOf(context),
    );
    try {
      tp.layout();
      return tp.width;
    } finally {
      tp.dispose();
    }
  }
}

class _PodButton extends StatelessWidget {
  const _PodButton({
    required this.tooltip,
    required this.onTap,
    required this.child,
  });

  final String tooltip;
  final VoidCallback? onTap;
  final Widget child;

  @override
  Widget build(BuildContext context) => Tooltip(
    message: tooltip,
    child: Material(
      color: Colors.transparent,
      child: InkWell(
        onTap: onTap,
        customBorder: const CircleBorder(),
        child: SizedBox(
          width: TgChatHeader._s,
          height: TgChatHeader._s,
          child: Center(child: child),
        ),
      ),
    ),
  );
}

enum _GlassGlyph { back, search }

/// 细线圆头图标：返回箭头与放大镜，形状参考 Telegram 官方玻璃图标。
class _GlassIconPainter extends CustomPainter {
  const _GlassIconPainter({required this.glyph, required this.color});

  final _GlassGlyph glyph;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = 2.0
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round;
    final c = Offset(size.width / 2, size.height / 2);
    switch (glyph) {
      case _GlassGlyph.back:
        // 水平线 (-6.75,0)->(8,0)，两条斜线 (-7,0)->(0,±7)
        canvas.drawLine(c + const Offset(8, 0), c + const Offset(-6.75, 0), paint);
        canvas.drawLine(c + const Offset(-7, 0), c + const Offset(0, -7), paint);
        canvas.drawLine(c + const Offset(-7, 0), c + const Offset(0, 7), paint);
      case _GlassGlyph.search:
        canvas.drawCircle(c + const Offset(-1.5, -1.5), 6.5, paint);
        canvas.drawLine(c + const Offset(3.4, 3.4), c + const Offset(8, 8), paint);
    }
  }

  @override
  bool shouldRepaint(_GlassIconPainter old) =>
      old.glyph != glyph || old.color != color;
}
