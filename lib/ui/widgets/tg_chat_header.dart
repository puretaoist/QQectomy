/// Telegram 13 悬浮三胶囊毛玻璃聊天顶栏（返回胶囊 / 自动测宽标题胶囊 / 更多胶囊），
/// 搜索时中间胶囊 320ms `easeOutQuint` 原地拉宽变形为透明搜索输入，不跳页、不叠双顶栏。
library;

import 'dart:math' as math;
import 'dart:ui' show lerpDouble;

import 'package:flutter/material.dart';

import '../../api/echo_models.dart';
import '../theme/telegram_theme.dart';
import 'glass_surface.dart';
import 'telegram_avatar.dart';

class TgChatHeader extends StatelessWidget {
  const TgChatHeader({
    super.key,
    required this.title,
    required this.subtitle,
    required this.isGroup,
    required this.avatarCorners,
    required this.currentRoute,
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
    this.searchMatchLabel,
  });

  static const double totalHeight = 58.0; // s(46) + 2*p(6)
  static const double _p = 6.0;
  static const double _s = 46.0;

  final String title;
  final String subtitle;
  final bool isGroup;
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
  final String? searchMatchLabel;

  @override
  Widget build(BuildContext context) {
    final titleStyle = TextStyle(
      color: TelegramColors.textPrimary,
      fontSize: 17,
      fontWeight: FontWeight.w700,
    );
    final subStyle = TextStyle(
      color: TelegramColors.textSecondary,
      fontSize: 12.5,
    );

    final hasLeft = onBack != null || searching;
    final leftBound = hasLeft ? (_s + _p) : _p;
    final rightBoundOffset = _s + _p;

    return SizedBox(
      height: totalHeight,
      child: LayoutBuilder(
        builder: (ctx, c) {
          final maxW = c.maxWidth;
          final rightBound = maxW - rightBoundOffset;
          final availW = math.max(0.0, rightBound - leftBound);
          final textW = math.max(
            _measure(ctx, title, titleStyle),
            _measure(ctx, subtitle, subStyle),
          );
          final compactW = math.min(availW, textW + 84.0);

          return TweenAnimationBuilder<double>(
            tween: Tween<double>(begin: 0, end: searching ? 1 : 0),
            duration: const Duration(milliseconds: 320),
            curve: Curves.easeOutQuint,
            builder: (ctx, raw, _) {
              final t = raw.clamp(0.0, 1.0);
              final midW = lerpDouble(compactW, availW, t)!;
              final midLeft = math.max(
                leftBound,
                (rightBound + leftBound - midW) / 2,
              );
              final avatarAlpha = 1.0 - t;
              final avatarScale = lerpDouble(0.95, 1.0, avatarAlpha)!;

              return Stack(
                clipBehavior: Clip.none,
                children: <Widget>[
                  if (hasLeft)
                    Positioned(
                      left: _p,
                      top: _p,
                      width: _s,
                      height: _s,
                      child: GlassSurface.capsule(
                        radius: 23,
                        alignment: Alignment.center,
                        padding: EdgeInsets.zero,
                        child: IconButton(
                          tooltip: searching ? '退出搜索' : '返回',
                          onPressed: searching ? onExitSearch : onBack,
                          icon: Icon(
                            Icons.arrow_back_rounded,
                            color: TelegramColors.textSecondary,
                            size: 22,
                          ),
                        ),
                      ),
                    ),

                  // 中间自适应玻璃胶囊：常态显示头像+标题，搜索态原地拉宽变形为透明搜索框
                  Positioned(
                    left: midLeft + _p,
                    top: _p,
                    width: math.max(0.0, midW - 2 * _p),
                    height: _s,
                    child: GlassSurface.capsule(
                      radius: 23,
                      padding: EdgeInsets.zero,
                      child: ClipRRect(
                        borderRadius: BorderRadius.circular(23),
                        child: Stack(
                          children: <Widget>[
                            if (avatarAlpha > 0.01)
                              Positioned.fill(
                                child: IgnorePointer(
                                  ignoring: searching,
                                  child: Opacity(
                                    opacity: avatarAlpha,
                                    child: Transform.scale(
                                      scale: avatarScale,
                                      child: InkWell(
                                        onTap: onShowInfo,
                                        borderRadius: BorderRadius.circular(23),
                                        child: Padding(
                                          padding: const EdgeInsets.only(
                                            left: 6,
                                            right: 14,
                                          ),
                                          child: Row(
                                            children: <Widget>[
                                              TelegramAvatar(
                                                name: title,
                                                size: 34,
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
                                                    Text(
                                                      title,
                                                      maxLines: 1,
                                                      overflow:
                                                          TextOverflow.ellipsis,
                                                      style: titleStyle,
                                                    ),
                                                    Text(
                                                      subtitle,
                                                      maxLines: 1,
                                                      overflow:
                                                          TextOverflow.ellipsis,
                                                      style: subStyle,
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
                                ),
                              ),
                            if ((searching || t > 0.01) &&
                                searchController != null &&
                                searchFocus != null &&
                                availW > 80)
                              Positioned(
                                left: 0,
                                top: 0,
                                width: math.max(0.0, availW - 2 * _p),
                                height: _s,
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
                                            cursorColor: TelegramColors.accent,
                                            cursorWidth: 1.5,
                                            style: TextStyle(
                                              color: TelegramColors.textPrimary,
                                              fontSize: 16.5,
                                            ),
                                            decoration: InputDecoration(
                                              isDense: true,
                                              border: InputBorder.none,
                                              hintText: '搜索聊天记录…',
                                              hintStyle: TextStyle(
                                                color: TelegramColors.textMuted,
                                                fontSize: 16.5,
                                              ),
                                              contentPadding: EdgeInsets.zero,
                                            ),
                                            onChanged: onSearchChanged,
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
                                                    TelegramColors.textSecondary,
                                              ),
                                            ),
                                          ),
                                        IconButton(
                                          tooltip: '清空',
                                          iconSize: 18,
                                          constraints:
                                              const BoxConstraints.tightFor(
                                                width: 36,
                                                height: 36,
                                              ),
                                          onPressed: () {
                                            searchController!.clear();
                                            onSearchChanged?.call('');
                                            searchFocus!.requestFocus();
                                          },
                                          icon: Icon(
                                            Icons.close_rounded,
                                            color: TelegramColors.textMuted,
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
                  ),

                  // 右侧菜单胶囊（搜索态随 t 淡出）
                  Positioned(
                    right: _p,
                    top: _p,
                    width: _s,
                    height: _s,
                    child: IgnorePointer(
                      ignoring: searching,
                      child: Opacity(
                        opacity: 1.0 - t,
                        child: GlassSurface.capsule(
                          radius: 23,
                          alignment: Alignment.center,
                          padding: EdgeInsets.zero,
                          child: PopupMenuButton<String>(
                            tooltip: '更多与通道切换',
                            icon: Icon(
                              Icons.more_vert_rounded,
                              color: TelegramColors.textSecondary,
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
                                      RoutePreference.fromWire(v.substring(6)),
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
                                      Icon(Icons.search_rounded, size: 19),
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
                                      Icon(Icons.info_outline_rounded, size: 19),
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
    )..layout();
    return tp.width;
  }
}
