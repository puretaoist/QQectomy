/// L4 共享 Telegram ActionBar（竖屏 56dp / 横屏 48dp，标题 20sp / 18sp）。
library;

import 'package:flutter/material.dart';

import '../theme/telegram_theme.dart';
import 'search_field_box.dart';

class TgActionBar extends StatelessWidget {
  const TgActionBar({
    super.key,
    required this.title,
    this.actions = const <Widget>[],
    this.topInset = 0,
    this.onBack,
    this.leading,
    this.subtitle,
    this.searching = false,
    this.searchController,
    this.searchFocus,
    this.searchHint = '搜索',
    this.onSearchChanged,
    this.onSearchCleared,
    this.onExitSearch,
  });

  final String title;
  final List<Widget> actions;
  final double topInset;
  final VoidCallback? onBack;
  final Widget? leading;
  final String? subtitle;
  final bool searching;
  final TextEditingController? searchController;
  final FocusNode? searchFocus;
  final String searchHint;
  final ValueChanged<String>? onSearchChanged;
  final VoidCallback? onSearchCleared;
  final VoidCallback? onExitSearch;

  static double heightOf(BuildContext context) {
    final size = MediaQuery.sizeOf(context);
    return size.width > size.height ? 48.0 : 56.0;
  }

  static double titleSizeOf(BuildContext context) {
    final size = MediaQuery.sizeOf(context);
    return size.width > size.height ? 18.0 : 20.0;
  }

  static Widget iconButton({
    Key? key,
    required IconData icon,
    required VoidCallback onPressed,
    String? tooltip,
    Color? color,
  }) => IconButton(
    key: key,
    onPressed: onPressed,
    iconSize: 23,
    color: color ?? TelegramColors.textSecondary,
    tooltip: tooltip,
    icon: Icon(icon),
  );

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final headerBg =
        theme.appBarTheme.backgroundColor ?? TelegramColors.bgHeader;
    final titleColor =
        theme.appBarTheme.foregroundColor ?? TelegramColors.textPrimary;
    final subColor = theme.colorScheme.onSurfaceVariant;

    final normalBar = AnimatedContainer(
      duration: const Duration(milliseconds: 180),
      curve: Curves.easeOutCubic,
      key: const ValueKey<String>('tg-action-normal'),
      color: headerBg,
      padding: EdgeInsets.only(top: topInset),
      child: SizedBox(
        height: heightOf(context),
        child: Row(
          children: <Widget>[
            if (onBack != null)
              iconButton(
                icon: Icons.arrow_back,
                onPressed: onBack!,
                tooltip: '返回',
                color: subColor,
              ),
            if (leading != null)
              Padding(
                padding: EdgeInsets.only(left: onBack == null ? 14 : 2, right: 10),
                child: leading!,
              ),
            Expanded(
              child: Padding(
                padding: EdgeInsets.only(
                  left: (onBack == null && leading == null) ? 16 : 2,
                ),
                child: Column(
                  mainAxisAlignment: MainAxisAlignment.center,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(
                      title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: titleColor,
                        fontSize: titleSizeOf(context),
                        fontWeight: FontWeight.w500,
                      ),
                    ),
                    if (subtitle != null)
                      Padding(
                        padding: const EdgeInsets.only(top: 1),
                        child: Text(
                          subtitle!,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            color: subColor,
                            fontSize: 13,
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
            for (final action in actions)
              Padding(padding: const EdgeInsets.only(left: 2), child: action),
            const SizedBox(width: 6),
          ],
        ),
      ),
    );

    if (searchController == null || searchFocus == null) {
      return normalBar;
    }

    return AnimatedSwitcher(
      duration: const Duration(milliseconds: 180),
      switchInCurve: Curves.easeOutCubic,
      switchOutCurve: Curves.easeInCubic,
      child: searching
          ? AnimatedContainer(
              duration: const Duration(milliseconds: 180),
              curve: Curves.easeOutCubic,
              key: const ValueKey<String>('tg-action-search'),
              color: headerBg,
              padding: EdgeInsets.fromLTRB(6, topInset + 6, 12, 8),
              child: Row(
                children: <Widget>[
                  IconButton(
                    tooltip: '返回',
                    onPressed: onExitSearch,
                    icon: Icon(
                      Icons.arrow_back_rounded,
                      color: subColor,
                    ),
                  ),
                  Expanded(
                    child: SearchFieldBox(
                      controller: searchController!,
                      focusNode: searchFocus!,
                      hintText: searchHint,
                      onChanged: onSearchChanged,
                      onCleared: onSearchCleared,
                    ),
                  ),
                ],
              ),
            )
          : normalBar,
    );
  }
}
